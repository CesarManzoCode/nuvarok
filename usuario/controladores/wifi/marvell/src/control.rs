//! El controlador: traduce lo que pide el servicio a órdenes del firmware y lo
//! que el firmware cuenta a tramas y eventos. No sabe por qué bus va.
//!
//! El firmware atiende una orden a la vez. Las que se contestan enseguida se
//! esperan; las que tardan (asociarse, buscar) quedan pendientes y las demás
//! hacen cola.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use biblioteca::tiempo::monotonico;

use controlador::familias::Comun;
use controlador::familias::wifi::*;
use controlador::modulo::Diario;
use controlador::{Avisos, Causa, Fallo, espera};

use crate::hc::{self, Equipo, Red, accion, aviso, control_mac, orden};
use crate::reorden::{Reorden, VENTANA};
use crate::transporte::{AVISO_PENDIENTE, Recogido, Transporte};

/// Lo que se espera la respuesta de una orden.
const PLAZO_ORDEN_US: u64 = 10_000_000;
const PLAZO_PENDIENTE_NS: i64 = 15_000_000_000;
const PLAZO_BUSQUEDA_NS: i64 = 30_000_000_000;
const MAX_REDES: usize = 128;
const MAX_CAIDAS: u32 = 3;
/// Estaciones que admite el punto de acceso del firmware.
const MAX_ESTACIONES: u16 = 8;
/// Tramas de un mismo identificador antes de proponer agregarlas.
const TRAMAS_PARA_AGREGAR: u16 = 32;
/// Descriptor de envío y tipos de paquete recibido.
const DESCRIPTOR_ENVIO: usize = 20;
const DESCRIPTOR_RECIBIDO: usize = 19;
const PAQUETE_GESTION: u16 = 0xE5;
const PAQUETE_AMSDU: u16 = 0xE6;
const PAQUETE_PEDIDO_BA: u16 = 0xE7;
/// La cabecera 802.11 de una trama de gestión y la de cuatro direcciones con
/// que viaja entre el equipo y el firmware.
const CABECERA_GESTION: usize = 24;
const CABECERA_CUATRO: usize = 30;
/// Subtipos de gestión.
const DISOCIACION: u8 = 0xA;
const AUTENTICACION: u8 = 0xB;
const DESAUTENTICACION: u8 = 0xC;
/// Lo que se queda en el canal para autenticarse.
const EN_CANAL_MS: u32 = 2_400;

/// Qué hacer con la respuesta de una orden que se dejó pendiente.
enum Que {
    Asociar,
    BuscarCorta,
    BuscarExtendida,
    Agregar { par: Mac, tid: u8 },
    Nada(&'static str),
}

struct Orden {
    codigo: u16,
    bss: u8,
    cuerpo: Vec<u8>,
    que: Que,
}

struct Pendiente {
    codigo: u16,
    numero: u8,
    que: Que,
    plazo: i64,
}

struct Busqueda {
    interfaz: u8,
    lotes: VecDeque<Vec<hc::CanalBuscado>>,
    nombres: Vec<Vec<u8>>,
    bssid: Mac,
    activa_ms: u16,
    pasiva_ms: u16,
    plazo: i64,
}

struct Conexion {
    interfaz: u8,
    bssid: Mac,
    mhz: u16,
    pedidos: Vec<u8>,
    cifrada: bool,
    ht: bool,
    conectada: bool,
    /// Autenticó el equipo: la respuesta puede traer su cabecera 802.11.
    mlme: bool,
}

/// Una estación asociada al punto de acceso propio.
struct Asociada {
    mac: Mac,
    /// El número que le puso el servicio, aprendido de lo que le envía.
    id: Option<u16>,
    ht: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Ba {
    Contando(u16),
    Pedida,
    Hecha,
    Negada,
}

struct Agregacion {
    par: Mac,
    tid: u8,
    estado: Ba,
}

pub struct Mwifiex {
    t: Box<dyn Transporte>,
    avisos: Avisos,
    diario: Diario,
    nombre: &'static str,
    eq: Equipo,
    mac: Mac,
    capacidades: Capacidades,
    numero: u8,
    /// Las interfaces puestas: identificador y dirección. El firmware lleva a
    /// la vez una de estación y una de punto de acceso, en el mismo canal.
    estacion: Option<(u8, Mac)>,
    ap: Option<(u8, Mac)>,
    /// La conexión que espera a que el servicio haga SAE.
    sae: Option<Box<(Conectar, Red)>>,
    /// El firmware ya entrega las tramas de autenticación.
    gestion_avisada: bool,
    /// El canal en que se está para autenticar (banda y número) y hasta cuándo.
    en_canal: Option<(u8, u8, i64)>,
    suspendida: bool,
    /// Lo último oído, para asociarse.
    redes: Vec<Red>,
    busqueda: Option<Busqueda>,
    conexion: Option<Conexion>,
    /// Frecuencia del punto de acceso propio, si está en marcha.
    punto: Option<u16>,
    estaciones: Vec<Asociada>,
    reorden: Reorden,
    agregaciones: Vec<Agregacion>,
    testigo: u8,
    cola: VecDeque<Orden>,
    pendiente: Option<Pendiente>,
    /// Lo que llegó mientras se esperaba una respuesta.
    guardado: Recogido,
    ahorra: bool,
    dormido: bool,
    /// Los bits de `CONTROL_MAC` en uso.
    filtro: u32,
    eventos: Vec<Evento>,
    tramas: Vec<Trama>,
    contadores: Contadores,
    caidas: u32,
}

fn ahora() -> i64 {
    monotonico() as i64
}

fn es_grupo(mac: &[u8]) -> bool {
    mac.first().is_some_and(|b| b & 1 != 0)
}

const DIFUSION: Mac = [0xFF; 6];

/// Una trama 802.3 con LLC/SNAP, como Ethernet II.
fn a_ethernet(destino: &[u8], origen: &[u8], llc: &[u8]) -> Option<Vec<u8>> {
    const RFC1042: [u8; 6] = [0xAA, 0xAA, 0x03, 0, 0, 0];
    const PUENTE: [u8; 6] = [0xAA, 0xAA, 0x03, 0, 0, 0xF8];
    let clase = llc.get(6..8)?;
    let es_snap = llc.starts_with(&PUENTE) || (llc.starts_with(&RFC1042) && clase != [0x80, 0xF3] && clase != [0x81, 0x37]);
    if !es_snap {
        return None;
    }
    let mut t = Vec::with_capacity(llc.len() + 8);
    t.extend_from_slice(destino);
    t.extend_from_slice(origen);
    t.extend_from_slice(llc.get(6..)?);
    Some(t)
}

/// Las partes de un A-MSDU, cada una como trama Ethernet.
fn separar_amsdu(mut d: &[u8]) -> Vec<Vec<u8>> {
    let mut partes = Vec::new();
    while let Some(cabeza) = d.get(..14) {
        let largo = usize::from(u16::from_be_bytes([hc::u8_en(cabeza, 12), hc::u8_en(cabeza, 13)]));
        let Some(cuerpo) = d.get(14..14 + largo) else { break };
        let (destino, origen) = (cabeza.get(..6).unwrap_or(&[]), cabeza.get(6..12).unwrap_or(&[]));
        partes.extend(a_ethernet(destino, origen, cuerpo));
        // Cada parte, salvo la última, se rellena a múltiplo de cuatro.
        let paso = (14 + largo + 3) & !3;
        d = d.get(paso..).unwrap_or(&[]);
    }
    partes
}

impl Mwifiex {
    pub fn nuevo(t: Box<dyn Transporte>, nombre: &'static str, avisos: Avisos, diario: Diario) -> Result<Mwifiex, Fallo> {
        let mut m = Mwifiex {
            t,
            avisos,
            diario,
            nombre,
            eq: Equipo::default(),
            mac: [0; 6],
            capacidades: Capacidades::default(),
            numero: 0,
            estacion: None,
            ap: None,
            sae: None,
            gestion_avisada: false,
            en_canal: None,
            suspendida: false,
            redes: Vec::new(),
            busqueda: None,
            conexion: None,
            punto: None,
            estaciones: Vec::new(),
            reorden: Reorden::default(),
            agregaciones: Vec::new(),
            testigo: 0,
            cola: VecDeque::new(),
            pendiente: None,
            guardado: Recogido::default(),
            ahorra: false,
            dormido: false,
            filtro: control_mac::RECIBIR | control_mac::ENVIAR | control_mac::ETHERNET_II,
            eventos: Vec::new(),
            tramas: Vec::new(),
            contadores: Contadores::default(),
            caidas: 0,
        };
        m.preparar().map_err(|f| f.en("iniciar el firmware"))?;
        m.declarar_capacidades();
        m.diario.anotar(format!("listo: {}", m.chip()));
        Ok(m)
    }

    // --- Órdenes ------------------------------------------------------------------------------------

    /// La interfaz del firmware que corresponde a una del servicio.
    fn bss_de(&self, interfaz: u8) -> Result<u8, Fallo> {
        if self.estacion.is_some_and(|e| e.0 == interfaz) {
            Ok(hc::BSS_ESTACION)
        } else if self.ap.is_some_and(|a| a.0 == interfaz) {
            Ok(hc::BSS_PUNTO)
        } else {
            Err(Fallo::nuevo(Causa::Argumento, "esa interfaz no está puesta"))
        }
    }

    fn interfaz_de(&self, bss: u8) -> Option<u8> {
        if bss == hc::BSS_PUNTO { self.ap.map(|a| a.0) } else { self.estacion.map(|e| e.0) }
    }

    /// La autenticación puede hacerla el equipo (SAE y el cambio rápido).
    fn autentica(&self) -> bool {
        self.t.autentica_el_equipo() && self.eq.claves_nuevas
    }

    fn despertar(&mut self) -> Result<(), Fallo> {
        if self.dormido {
            self.t.despertar()?;
            self.dormido = false;
        }
        Ok(())
    }

    fn lanzar(&mut self, codigo: u16, bss: u8, cuerpo: &[u8]) -> Result<u8, Fallo> {
        self.despertar()?;
        self.numero = self.numero.wrapping_add(1);
        self.t.mandar(&hc::mensaje(codigo, self.numero, bss, cuerpo))?;
        Ok(self.numero)
    }

    /// Espera la respuesta de esa orden; lo demás que llegue se guarda.
    fn esperar(&mut self, codigo: u16, numero: u8) -> Result<Vec<u8>, Fallo> {
        let (t, guardado) = (&mut self.t, &mut self.guardado);
        let mut hallada = None;
        espera::hasta(PLAZO_ORDEN_US, || {
            let mut r = Recogido::default();
            t.sondear(&mut r);
            let es = |m: &Vec<u8>| hc::respuesta(m).is_some_and(|x| x.codigo == codigo && x.numero == numero);
            if let Some(i) = r.respuestas.iter().position(es) {
                hallada = Some(r.respuestas.remove(i));
            }
            guardado.juntar(r);
            hallada.is_some() || guardado.caido.is_some() || t.ausente()
        });
        if !self.guardado.vacio() {
            // Que se entregue aunque no llegue otra interrupción.
            let _ = self.avisos.avisar(AVISO_PENDIENTE, [0; 4]);
        }
        match hallada {
            Some(m) => Ok(m),
            None if self.t.ausente() => Err(Fallo::ausente(&format!("la orden {codigo:#06x}"))),
            None => Err(Fallo::plazo(&format!("la orden {codigo:#06x}"))),
        }
    }

    /// Antes de una orden que se espera, hay que acabar la pendiente.
    fn terminar_pendiente(&mut self) -> Result<(), Fallo> {
        let Some(p) = &self.pendiente else { return Ok(()) };
        let (codigo, numero) = (p.codigo, p.numero);
        match self.esperar(codigo, numero) {
            Ok(m) => {
                self.respondida(&m);
                Ok(())
            }
            Err(f) => {
                if let Some(p) = self.pendiente.take() {
                    self.abandonar(p.que);
                }
                Err(f)
            }
        }
    }

    /// Una orden y el cuerpo de su respuesta.
    fn orden_en(&mut self, codigo: u16, bss: u8, cuerpo: &[u8]) -> Result<Vec<u8>, Fallo> {
        self.terminar_pendiente()?;
        let numero = self.lanzar(codigo, bss, cuerpo)?;
        let m = self.esperar(codigo, numero)?;
        let r = hc::respuesta(&m).ok_or_else(|| Fallo::protocolo("respuesta cortada"))?;
        if r.resultado != 0 {
            return Err(Fallo::nuevo(Causa::Rechazado, format!("el firmware rechazó la orden {codigo:#06x} ({})", r.resultado)));
        }
        Ok(r.cuerpo.to_vec())
    }

    /// Una orden de la interfaz de estación, que es también la del equipo.
    fn orden(&mut self, codigo: u16, cuerpo: &[u8]) -> Result<Vec<u8>, Fallo> {
        self.orden_en(codigo, hc::BSS_ESTACION, cuerpo)
    }

    /// Lo que no es imprescindible: si falla, queda dicho.
    fn intentar(&mut self, que: &str, r: Result<Vec<u8>, Fallo>) {
        if let Err(f) = r {
            self.diario.avisar(format!("{que}: {}", f.texto));
        }
    }

    fn encolar(&mut self, codigo: u16, bss: u8, cuerpo: Vec<u8>, que: Que) {
        // Una cola que crece sin fin es un firmware que no contesta.
        if self.cola.len() < 64 {
            self.cola.push_back(Orden { codigo, bss, cuerpo, que });
        }
        self.despachar();
    }

    fn despachar(&mut self) {
        while self.pendiente.is_none() {
            let Some(o) = self.cola.pop_front() else { return };
            match self.lanzar(o.codigo, o.bss, &o.cuerpo) {
                Ok(numero) => {
                    let plazo = ahora().saturating_add(PLAZO_PENDIENTE_NS);
                    self.pendiente = Some(Pendiente { codigo: o.codigo, numero, que: o.que, plazo });
                }
                Err(f) => {
                    self.diario.avisar(format!("no se pudo mandar la orden {:#06x}: {}", o.codigo, f.texto));
                    self.abandonar(o.que);
                }
            }
        }
    }

    /// Una orden pendiente que ya no se va a contestar.
    fn abandonar(&mut self, que: Que) {
        match que {
            Que::Asociar => self.fallar_conexion(1),
            Que::BuscarCorta | Que::BuscarExtendida => self.fin_de_busqueda(true),
            Que::Agregar { par, tid } => self.marcar_agregacion(par, tid, Ba::Negada),
            Que::Nada(_) => {}
        }
    }

    fn respondida(&mut self, m: &[u8]) {
        let Some(r) = hc::respuesta(m) else { return };
        let es = self.pendiente.as_ref().is_some_and(|p| p.codigo == r.codigo && p.numero == r.numero);
        let Some(p) = self.pendiente.take_if(|_| es) else { return };
        match p.que {
            Que::Asociar => self.asociada(r.resultado, r.cuerpo),
            Que::BuscarCorta => {
                if r.resultado != 0 {
                    return self.fin_de_busqueda(true);
                }
                for red in hc::redes_de_respuesta(r.cuerpo) {
                    self.red_oida(red);
                }
                self.siguiente_lote();
            }
            // Las redes llegan después, en avisos.
            Que::BuscarExtendida => {
                if r.resultado != 0 {
                    self.diario.avisar(format!("el firmware no quiso buscar ({})", r.resultado));
                    self.fin_de_busqueda(true);
                }
            }
            Que::Agregar { par, tid } => {
                let bien = r.resultado == 0 && hc::u8_en(r.cuerpo, 0) == 0 && hc::le16(r.cuerpo, 8) == 0;
                self.marcar_agregacion(par, tid, if bien { Ba::Hecha } else { Ba::Negada });
            }
            Que::Nada(que) => {
                if r.resultado != 0 {
                    self.diario.avisar(format!("{que}: el firmware contestó {}", r.resultado));
                }
            }
        }
    }

    // --- Arranque -----------------------------------------------------------------------------------

    fn preparar(&mut self) -> Result<(), Fallo> {
        if let Some((codigo, cuerpo)) = self.t.orden_previa() {
            self.orden(codigo, &cuerpo)?;
        }
        self.orden(orden::INICIAR, &[])?;
        // La estructura en blanco, con la dirección en unos.
        let mut pedido = [0u8; 63];
        pedido[8..14].copy_from_slice(&DIFUSION);
        let r = self.orden(orden::ESPECIFICACION, &pedido)?;
        self.eq = Equipo::leer(&r).ok_or_else(|| Fallo::protocolo("el firmware no dijo lo que es el chip"))?;
        if self.eq.mac == [0; 6] || es_grupo(&self.eq.mac) {
            return Err(Fallo::protocolo("el firmware dio una dirección imposible"));
        }
        self.mac = self.eq.mac;
        self.t.fijar_puertos(self.eq.puerto_final);

        let mut bufer = Vec::from(accion::PONER.to_le_bytes());
        bufer.extend_from_slice(&self.t.bufer().to_le_bytes());
        bufer.extend_from_slice(&[0; 4]);
        let r = self.orden(orden::BUFER_TX, &bufer)?;
        match hc::le16(&r, 4) {
            0 => {}
            fin => self.t.fijar_puertos(fin),
        }
        self.filtro = control_mac::RECIBIR | control_mac::ENVIAR | control_mac::ETHERNET_II;
        self.poner_filtro()?;
        // Recibir varias tramas juntas en una.
        let mut amsdu = Vec::from(accion::PONER.to_le_bytes());
        amsdu.extend_from_slice(&1u16.to_le_bytes());
        amsdu.extend_from_slice(&[0; 2]);
        let r = self.orden(orden::AMSDU, &amsdu);
        self.intentar("activar A-MSDU", r);
        // La regla del país según las balizas (802.11d, identificador 9).
        let mut mib = Vec::from(accion::PONER.to_le_bytes());
        for v in [9u16, 2, 1] {
            mib.extend_from_slice(&v.to_le_bytes());
        }
        let r = self.orden(orden::MIB, &mib);
        self.intentar("activar 802.11d", r);
        Ok(())
    }

    fn poner_filtro(&mut self) -> Result<(), Fallo> {
        let filtro = self.filtro.to_le_bytes();
        self.orden(orden::CONTROL_MAC, &filtro)?;
        if self.ap.is_some() {
            self.orden_en(orden::CONTROL_MAC, hc::BSS_PUNTO, &filtro)?;
        }
        Ok(())
    }

    fn declarar_capacidades(&mut self) {
        let ht = self.eq.capacidades & hc::capacidad::N != 0;
        let mut bandas = vec![CapacidadesBanda {
            banda: Banda::G2,
            canales: (1..=13u16).map(|n| CanalChip { mhz: 2407 + 5 * n, potencia_max: 20, limites: 0 }).collect(),
            tasas: 0xFFF,
            ht: ht.then(|| self.eq.capacidad_ht(true)),
            ..CapacidadesBanda::default()
        }];
        let vht = self.eq.con_vht().then(|| self.eq.capacidad_vht(None));
        if self.eq.cinco_ghz() {
            let radar = limite::RADAR | limite::SOLO_ESCUCHAR;
            let numeros = [36u16, 40, 44, 48, 52, 56, 60, 64, 100, 104, 108, 112, 116, 120, 124, 128, 132, 136, 140, 149, 153, 157, 161, 165];
            let canales = numeros
                .iter()
                .map(|&n| CanalChip { mhz: 5000 + 5 * n, potencia_max: 20, limites: if (52..=140).contains(&n) { radar } else { 0 } })
                .collect();
            bandas.push(CapacidadesBanda {
                banda: Banda::G5,
                canales,
                tasas: 0xFF0,
                ht: ht.then(|| self.eq.capacidad_ht(true)),
                vht,
                ..CapacidadesBanda::default()
            });
        }
        let antenas = if self.eq.flujos() >= 2 { 3 } else { 1 };
        self.capacidades = Capacidades {
            reparto: Reparto::Firmware,
            // OWE va entero en la asociación; SAE y el cambio rápido, solo donde
            // el firmware deja autenticar al equipo.
            sabe: sabe::PUNTO_ACCESO
                | sabe::GESTION_PROTEGIDA
                | sabe::OWE
                | if self.autentica() { sabe::SAE_EXTERNA | sabe::AUTENTICA_FT } else { 0 },
            bandas,
            cifrados: vec![Cifrado::Wep40, Cifrado::Wep104, Cifrado::Tkip, Cifrado::Ccmp128, Cifrado::BipCmac128],
            combinaciones: vec![Combinacion { estaciones: 1, puntos: 1, total: 2, canales: 1 }],
            antenas_tx: antenas,
            antenas_rx: antenas,
            nombres_por_busqueda: 4,
            mtu_maximo: 1500,
            max_estaciones: MAX_ESTACIONES,
            ..Capacidades::default()
        };
    }

    // --- Lo que llega -------------------------------------------------------------------------------

    fn entregar(&mut self, r: Recogido, n: &mut Novedades) {
        for nota in r.notas {
            self.diario.avisar(nota);
        }
        for m in r.respuestas {
            self.respondida(&m);
        }
        for a in r.avisos {
            self.avisado(&a);
        }
        for d in r.datos {
            self.recibido(d);
        }
        for (marca, bien) in r.enviadas {
            if !bien {
                self.contadores.tx_errores = self.contadores.tx_errores.wrapping_add(1);
            }
            if marca != 0 {
                n.enviadas.push(Enviada { marca, acusada: bien, intentos: 1, tramas: 1, acusadas: u16::from(bien), ..Enviada::default() });
            }
        }
        if r.hay_lugar {
            n.hay_lugar = 0x0F;
        }
        if let Some(porque) = r.caido {
            self.caida(porque);
        }
    }

    /// Entrega lo guardado y `nuevo`, sigue con la cola y junta las novedades.
    fn recoger(&mut self, nuevo: Recogido, n: &mut Novedades) {
        let mut r = core::mem::take(&mut self.guardado);
        r.juntar(nuevo);
        self.entregar(r, n);
        let mut vencidas = Vec::new();
        self.reorden.vencer(ahora(), &mut vencidas);
        for d in vencidas {
            self.entregar_paquete(&d);
        }
        self.despachar();
        n.tramas.append(&mut self.tramas);
        n.eventos.append(&mut self.eventos);
    }

    fn avisado(&mut self, a: &[u8]) {
        let causa = hc::le32(a, 0);
        let cual = causa as u16;
        let bss = (causa >> 24) as u8;
        let cuerpo = a.get(4..).unwrap_or(&[]);
        match cual {
            aviso::ENLACE_PERDIDO | aviso::DESAUTENTICADO | aviso::DESASOCIADO if bss == hc::BSS_ESTACION => {
                let motivo = if cual == aviso::ENLACE_PERDIDO { 4 } else { hc::le16(cuerpo, 0) };
                self.desconectada(motivo);
            }
            aviso::DESPIERTO => self.dormido = false,
            aviso::A_DORMIR => self.a_dormir(),
            aviso::MIC_MALO_GRUPO | aviso::MIC_MALO_PROPIO => {
                if let Some(c) = &self.conexion {
                    let grupo = cual == aviso::MIC_MALO_GRUPO;
                    self.eventos.push(Evento::FalloMichael { interfaz: c.interfaz, mac: c.bssid, grupo });
                }
            }
            aviso::AP_ENTRA => self.entra(cuerpo),
            aviso::AP_SALE => self.sale(cuerpo),
            aviso::ADDBA => self.contestar_addba(bss, cuerpo),
            aviso::DELBA => self.delba(cuerpo),
            aviso::BUSQUEDA => {
                if self.busqueda.is_some() {
                    let (redes, mas) = hc::redes_de_aviso(cuerpo);
                    for red in redes {
                        self.red_oida(red);
                    }
                    if !mas {
                        self.siguiente_lote();
                    }
                }
            }
            aviso::VOLCADO => self.caida(String::from("el firmware avisó un fallo y ofrece volcar su memoria")),
            _ => self.diario.anotar(format!("aviso {cual:#06x} del firmware")),
        }
    }

    fn a_dormir(&mut self) {
        if !self.ahorra || self.pendiente.is_some() || !self.cola.is_empty() {
            return;
        }
        match self.t.dejar_dormir(&hc::confirmar_sueno()) {
            Ok(()) => self.dormido = true,
            Err(f) => self.diario.anotar(format!("no se le pudo confirmar el sueño: {}", f.texto)),
        }
    }

    // --- Buscar -------------------------------------------------------------------------------------

    fn red_oida(&mut self, red: Red) {
        let Some(interfaz) = self.busqueda.as_ref().map(|b| b.interfaz) else { return };
        if red.mhz == 0 {
            return;
        }
        self.tramas.push(Trama {
            datos: red.como_trama(self.mac),
            formato: Formato::Dot11,
            interfaz: Some(interfaz),
            mhz: red.mhz,
            senal: red.senal,
            marcas: recibida::EN_BUSQUEDA,
            ..Trama::default()
        });
        self.redes.retain(|r| r.bssid != red.bssid);
        if self.redes.len() >= MAX_REDES {
            self.redes.remove(0);
        }
        self.redes.push(red);
    }

    fn siguiente_lote(&mut self) {
        let extendida = self.t.busqueda_extendida();
        let Some(b) = &mut self.busqueda else { return };
        let Some(canales) = b.lotes.pop_front() else { return self.fin_de_busqueda(false) };
        let pedido = hc::Busqueda {
            canales: &canales,
            nombres: &b.nombres,
            bssid: b.bssid,
            activa_ms: b.activa_ms,
            pasiva_ms: b.pasiva_ms,
        };
        let (codigo, cuerpo, que) = if extendida {
            (orden::BUSCAR_EXTENDIDO, hc::buscar_extendida(&pedido), Que::BuscarExtendida)
        } else {
            (orden::BUSCAR, hc::buscar_corta(&pedido), Que::BuscarCorta)
        };
        self.encolar(codigo, hc::BSS_ESTACION, cuerpo, que);
    }

    fn fin_de_busqueda(&mut self, cancelada: bool) {
        if let Some(b) = self.busqueda.take() {
            self.eventos.push(Evento::FinBusqueda { interfaz: b.interfaz, cancelada });
        }
    }

    // --- Conexión -----------------------------------------------------------------------------------

    fn asociada(&mut self, resultado: u16, cuerpo: &[u8]) {
        let Some(c) = &mut self.conexion else { return };
        // Si autenticó el equipo puede venir la trama entera: se salta su cabecera.
        let cuerpo = match hc::mac_en(cuerpo, 16) {
            Some(b) if c.mlme && b == c.bssid && cuerpo.len() >= CABECERA_GESTION + 6 => cuerpo.get(CABECERA_GESTION..).unwrap_or(&[]),
            _ => cuerpo,
        };
        // Capacidades, estado, número de asociación y elementos.
        let estado = match (resultado, cuerpo.len() >= 6, hc::le16(cuerpo, 2)) {
            (0, true, 0) => 0,
            (_, true, e) if e != 0 => e,
            _ => 1,
        };
        c.conectada = estado == 0;
        let evento = Evento::Conectada {
            interfaz: c.interfaz,
            estado,
            bssid: c.bssid,
            mhz: c.mhz,
            pedidos: c.pedidos.clone(),
            respuesta: cuerpo.get(6..).unwrap_or(&[]).to_vec(),
            autorizada: estado == 0 && !c.cifrada,
            itinerancia: false,
        };
        self.eventos.push(evento);
        if estado != 0 {
            self.diario.avisar(format!("la asociación falló: resultado {resultado}, estado {estado}"));
            self.conexion = None;
        }
    }

    fn fallar_conexion(&mut self, estado: u16) {
        let Some(c) = self.conexion.take_if(|c| !c.conectada) else { return };
        self.eventos.push(Evento::Conectada {
            interfaz: c.interfaz,
            estado,
            bssid: c.bssid,
            mhz: c.mhz,
            pedidos: c.pedidos,
            respuesta: Vec::new(),
            autorizada: false,
            itinerancia: false,
        });
    }

    /// El punto cortó o se perdió el enlace.
    fn desconectada(&mut self, motivo: u16) {
        let Some(c) = self.conexion.take_if(|c| c.conectada) else { return };
        self.olvidar_par(c.bssid);
        self.eventos.push(Evento::Desconectada { interfaz: c.interfaz, motivo, del_punto: true, elementos: Vec::new() });
    }

    // --- Punto de acceso ----------------------------------------------------------------------------

    fn entra(&mut self, cuerpo: &[u8]) {
        let Some((interfaz, _)) = self.ap else { return };
        // Dos bytes, dirección, tipo, largo, control de trama, capacidades,
        // intervalo de escucha y los elementos.
        let Some(mac) = hc::mac_en(cuerpo, 2) else { return };
        let mut suyos: &[u8] = &[];
        if hc::le16(cuerpo, 8) == 0x0100 + 104 {
            let resto = match cuerpo.get(12).map(|b| b & 0xF0) {
                // Una reasociación lleva delante el punto anterior.
                Some(0x20) => 12,
                _ => 6,
            };
            let largo = usize::from(hc::le16(cuerpo, 10)).saturating_sub(resto);
            let inicio = 12 + resto;
            suyos = cuerpo.get(inicio..inicio.saturating_add(largo).min(cuerpo.len())).unwrap_or(&[]);
        }
        let ht = hc::elementos(suyos).any(|e| e.0 == 45);
        self.estaciones.retain(|e| e.mac != mac);
        if self.estaciones.len() < usize::from(MAX_ESTACIONES) {
            self.estaciones.push(Asociada { mac, id: None, ht });
        }
        self.eventos.push(Evento::EstacionEntra { interfaz, mac, elementos: suyos.to_vec() });
    }

    fn sale(&mut self, cuerpo: &[u8]) {
        let Some((interfaz, _)) = self.ap else { return };
        let Some(mac) = hc::mac_en(cuerpo, 2) else { return };
        self.olvidar_estacion(mac);
        self.eventos.push(Evento::EstacionSale { interfaz, mac, motivo: hc::le16(cuerpo, 0) });
    }

    fn olvidar_estacion(&mut self, mac: Mac) {
        self.estaciones.retain(|e| e.mac != mac);
        self.olvidar_par(mac);
    }

    /// Lo que se llevaba de las agregaciones con alguien que ya no está.
    fn olvidar_par(&mut self, mac: Mac) {
        self.reorden.cerrar_de(mac);
        self.agregaciones.retain(|a| a.par != mac);
    }

    fn bajar_punto(&mut self) -> Result<(), Fallo> {
        if self.punto.take().is_none() {
            return Ok(());
        }
        for e in core::mem::take(&mut self.estaciones) {
            self.olvidar_par(e.mac);
        }
        self.orden_en(orden::AP_PARAR, hc::BSS_PUNTO, &[]).map(drop)
    }

    fn levantar_punto(&mut self, que: &PuntoFirmware) -> Result<(), Fallo> {
        let s = &que.seguridad;
        let protegido = match s.akm {
            None if s.pareja.is_none() => false,
            Some(Akm::Psk | Akm::PskSha256) if !s.wpa1 && s.pareja == Some(Cifrado::Ccmp128) && s.grupo == Some(Cifrado::Ccmp128) => true,
            _ => return Err(Fallo::no_soportado("en el punto de acceso de este firmware, otra cosa que abierto o WPA2 con CCMP")),
        };
        let canal = &que.canal;
        // Dónde queda el segundo canal de 20 MHz del par de 40 del primario.
        let segundo = match canal.ancho {
            Ancho::M20SinHt | Ancho::M20 => 0,
            Ancho::M40 if canal.centro > canal.primario => 1,
            Ancho::M40 if canal.centro < canal.primario => 3,
            Ancho::M40 => 0,
            ancho => {
                // En 80+80 el centro es el del primer trozo.
                let mitad = if ancho == Ancho::M80Mas80 { 40 } else { ancho.mhz() / 2 };
                let desde = canal.centro.saturating_sub(mitad).saturating_add(10);
                if (canal.primario.saturating_sub(desde) / 20) % 2 == 0 { 1 } else { 3 }
            }
        };
        let ht = (canal.ancho != Ancho::M20SinHt && self.eq.capacidades & hc::capacidad::N != 0)
            .then(|| self.eq.capacidad_ht(segundo != 0));
        let pedido = hc::Punto {
            ssid: &que.ssid,
            oculto: que.oculto,
            mhz: canal.primario,
            segundo,
            periodo: que.baliza.intervalo.clamp(50, 4000),
            dtim: que.baliza.dtim.clamp(1, 100),
            protegido,
            ht,
        };
        if self.eq.con_vht() {
            let activo = ht.is_some() && canal.banda == Banda::G5;
            let c = hc::configurar_11ac_punto(self.eq.vht, activo, canal.ancho >= Ancho::M80);
            let r = self.orden_en(orden::CONFIGURAR_11AC, hc::BSS_PUNTO, &c);
            self.intentar("preparar 802.11ac en el punto de acceso", r);
        }
        self.orden_en(orden::AP_CONFIGURAR, hc::BSS_PUNTO, &hc::configurar_punto(&pedido))?;
        self.orden_en(orden::AP_ARRANCAR, hc::BSS_PUNTO, &[])?;
        self.orden_en(orden::CONTROL_MAC, hc::BSS_PUNTO, &self.filtro.to_le_bytes())?;
        self.punto = Some(canal.primario);
        Ok(())
    }

    // --- Agregación ---------------------------------------------------------------------------------

    fn contestar_addba(&mut self, bss: u8, cuerpo: &[u8]) {
        // Resultado, par, testigo, parámetros, plazo y número inicial.
        let Some(par) = hc::mac_en(cuerpo, 1) else { return };
        if cuerpo.len() < 14 {
            return;
        }
        let parametros = hc::le16(cuerpo, 8);
        let tid = ((parametros >> 2) & 0x0F) as u8;
        let pedida = parametros >> 6;
        let ventana = if pedida == 0 { VENTANA } else { pedida.min(VENTANA) };
        let mut antes = Vec::new();
        self.reorden.abrir(par, tid, ventana, hc::le16(cuerpo, 12), &mut antes);
        for d in antes {
            self.entregar_paquete(&d);
        }
        let mut r = vec![0u8];
        r.extend_from_slice(&par);
        r.push(hc::u8_en(cuerpo, 7));
        r.extend_from_slice(&[0; 2]);
        r.extend_from_slice(&((parametros & 0x3F) | ventana << 6).to_le_bytes());
        r.extend_from_slice(cuerpo.get(10..14).unwrap_or(&[]));
        let pendiente = self.cola.len();
        if pendiente < 64 {
            self.cola.push_back(Orden { codigo: orden::ADDBA_CONTESTAR, bss, cuerpo: r, que: Que::Nada("aceptar una agregación") });
        }
        self.despachar();
    }

    fn delba(&mut self, cuerpo: &[u8]) {
        let Some(par) = hc::mac_en(cuerpo, 1) else { return };
        let parametros = hc::le16(cuerpo, 7);
        let tid = (parametros >> 12) as u8;
        // Con el bit de iniciador, el acuerdo que cierra es el suyo de envío.
        if parametros & 0x0800 != 0 {
            let mut antes = Vec::new();
            self.reorden.cerrar(par, tid, &mut antes);
            for d in antes {
                self.entregar_paquete(&d);
            }
        } else {
            self.agregaciones.retain(|a| a.par != par || a.tid != tid);
        }
    }

    fn marcar_agregacion(&mut self, par: Mac, tid: u8, estado: Ba) {
        if let Some(a) = self.agregaciones.iter_mut().find(|a| a.par == par && a.tid == tid) {
            a.estado = estado;
        }
    }

    /// Cuenta lo enviado a `par` y, si es mucho, le propone un acuerdo.
    fn contar_para_agregar(&mut self, par: Mac, tid: u8) {
        let i = match self.agregaciones.iter().position(|a| a.par == par && a.tid == tid) {
            Some(i) => i,
            None => {
                self.agregaciones.push(Agregacion { par, tid, estado: Ba::Contando(0) });
                self.agregaciones.len() - 1
            }
        };
        let Some(a) = self.agregaciones.get_mut(i) else { return };
        let Ba::Contando(van) = a.estado else { return };
        if van < TRAMAS_PARA_AGREGAR {
            a.estado = Ba::Contando(van + 1);
            return;
        }
        a.estado = Ba::Pedida;
        self.testigo = self.testigo.wrapping_add(1).max(1);
        let mut c = vec![0u8];
        c.extend_from_slice(&par);
        c.push(self.testigo);
        // Identificador, ventana de 64 y acuse de bloque inmediato.
        c.extend_from_slice(&(u16::from(tid) << 2 | VENTANA << 6 | 0x02).to_le_bytes());
        c.extend_from_slice(&[0; 4]);
        let bss = if self.estaciones.iter().any(|e| e.mac == par) { hc::BSS_PUNTO } else { hc::BSS_ESTACION };
        self.encolar(orden::ADDBA_PEDIR, bss, c, Que::Agregar { par, tid });
    }

    // --- Datos --------------------------------------------------------------------------------------

    /// Un paquete recibido, desde su descriptor.
    fn recibido(&mut self, d: Vec<u8>) {
        if d.len() < DESCRIPTOR_RECIBIDO {
            self.contadores.rx_errores = self.contadores.rx_errores.wrapping_add(1);
            return;
        }
        let donde = usize::from(hc::le16(&d, 4));
        let clase = hc::le16(&d, 6);
        let numero = hc::le16(&d, 8);
        let tid = hc::u8_en(&d, 10);
        let Some(origen) = hc::mac_en(&d, donde.saturating_add(6)) else { return };
        let destino_de_grupo = d.get(donde..).is_some_and(es_grupo);
        let bss = hc::u8_en(&d, 0);
        if clase == PAQUETE_GESTION {
            return self.gestion_recibida(bss, &d);
        }
        let par = match bss {
            hc::BSS_PUNTO => origen,
            _ => self.conexion.as_ref().map_or(origen, |c| c.bssid),
        };
        let mut salida = Vec::new();
        match clase {
            PAQUETE_PEDIDO_BA => self.reorden.avanzar(par, tid, numero, ahora(), &mut salida),
            _ if destino_de_grupo => salida.push(d),
            _ => self.reorden.meter(par, tid, numero, d, ahora(), &mut salida),
        }
        for d in salida {
            self.entregar_paquete(&d);
        }
    }

    /// Un paquete ya en orden: de 802.3 a Ethernet, y a quien le toque.
    fn entregar_paquete(&mut self, d: &[u8]) {
        let largo = usize::from(hc::le16(d, 2));
        let donde = usize::from(hc::le16(d, 4));
        let Some(paquete) = d.get(donde..donde.saturating_add(largo)) else {
            self.contadores.rx_errores = self.contadores.rx_errores.wrapping_add(1);
            return;
        };
        if paquete.len() < 14 {
            return;
        }
        // Señal sobre ruido y ruido.
        let ruido = hc::u8_en(d, 13) as i8;
        let senal = (hc::u8_en(d, 12) as i8).saturating_add(ruido);
        let tid = hc::u8_en(d, 10);
        let bss = hc::u8_en(d, 0);
        if hc::le16(d, 6) == PAQUETE_AMSDU {
            for t in separar_amsdu(paquete) {
                self.entregar_trama(bss, t, senal, ruido, tid);
            }
            return;
        }
        let entera = match (paquete.get(..6), paquete.get(6..12), paquete.get(14..)) {
            (Some(destino), Some(origen), Some(llc)) => a_ethernet(destino, origen, llc),
            _ => None,
        };
        let t = entera.unwrap_or_else(|| paquete.to_vec());
        self.entregar_trama(bss, t, senal, ruido, tid);
    }

    fn entregar_trama(&mut self, bss: u8, t: Vec<u8>, senal: i8, ruido: i8, tid: u8) {
        let Some(interfaz) = self.interfaz_de(bss) else { return };
        if t.len() < 14 {
            return;
        }
        let mhz = match bss {
            hc::BSS_PUNTO => {
                // Lo que va de una estación a otra lo reenvía el equipo.
                let grupo = es_grupo(&t);
                let para_otra = self.estaciones.iter().any(|e| t.starts_with(&e.mac));
                if (grupo || para_otra) && self.enviar(hc::BSS_PUNTO, &t, 0, 0).is_err() {
                    self.contadores.tx_errores = self.contadores.tx_errores.wrapping_add(1);
                }
                if para_otra {
                    return;
                }
                self.punto.unwrap_or(0)
            }
            _ => self.conexion.as_ref().map_or(0, |c| c.mhz),
        };
        self.contadores.rx_tramas = self.contadores.rx_tramas.wrapping_add(1);
        self.contadores.rx_bytes = self.contadores.rx_bytes.wrapping_add(t.len() as u64);
        self.tramas.push(Trama {
            datos: t,
            formato: Formato::Ethernet,
            interfaz: Some(interfaz),
            marcas: recibida::DESCIFRADA | recibida::SIN_CABECERA | recibida::SIN_FINAL | recibida::ORDENADA,
            mhz,
            senal,
            ruido,
            tid: Some(tid),
            ..Trama::default()
        });
    }

    /// Antepone el descriptor de envío y lo manda.
    fn enviar(&mut self, bss: u8, trama: &[u8], tid: u8, marca: u32) -> Result<(), ErrorTx> {
        let largo = u16::try_from(trama.len()).map_err(|_| ErrorTx::Medida)?;
        let mut p = Vec::with_capacity(DESCRIPTOR_ENVIO + trama.len());
        p.extend_from_slice(&[bss, 0]);
        p.extend_from_slice(&largo.to_le_bytes());
        p.extend_from_slice(&(DESCRIPTOR_ENVIO as u16).to_le_bytes());
        p.extend_from_slice(&[0; 6]);
        p.push(tid);
        p.resize(DESCRIPTOR_ENVIO, 0);
        p.extend_from_slice(trama);
        if self.dormido {
            self.despertar().map_err(|_| ErrorTx::Ausente)?;
        }
        self.t.transmitir(&p, marca)
    }

    // --- Gestión ------------------------------------------------------------------------------------

    /// Pide que las tramas de autenticación y de despedida lleguen al equipo.
    fn avisar_gestion(&mut self) -> Result<(), Fallo> {
        if self.gestion_avisada {
            return Ok(());
        }
        let mascara = 1u32 << AUTENTICACION | 1 << DESAUTENTICACION | 1 << DISOCIACION;
        let mut d = Vec::from(accion::PONER.to_le_bytes());
        d.extend_from_slice(&mascara.to_le_bytes());
        self.orden(orden::AVISAR_GESTION, &d)?;
        self.gestion_avisada = true;
        Ok(())
    }

    /// Se queda en el canal de `bssid` para autenticarse con él.
    fn ir_al_canal(&mut self, bssid: Mac) -> Result<(), Fallo> {
        let Some(mhz) = self.redes.iter().find(|r| r.bssid == bssid).map(|r| r.mhz) else {
            return Err(Fallo::nuevo(Causa::Argumento, "no se sabe en qué canal está ese punto: hay que buscar de nuevo"));
        };
        let (banda, numero) = (u8::from(mhz >= 3000), numero_de(mhz).unwrap_or(0));
        if self.en_canal.is_some_and(|c| c.0 == banda && c.1 == numero && ahora() < c.2) {
            return Ok(());
        }
        self.salir_del_canal();
        let r = self.orden(orden::QUEDARSE_EN_CANAL, &hc::quedarse(Some((banda, numero)), EN_CANAL_MS))?;
        if hc::u8_en(&r, 2) != 0 {
            return Err(Fallo::nuevo(Causa::Rechazado, format!("el firmware no quiso quedarse en el canal {numero} ({})", hc::u8_en(&r, 2))));
        }
        self.en_canal = Some((banda, numero, ahora().saturating_add(i64::from(EN_CANAL_MS) * 1_000_000)));
        Ok(())
    }

    fn salir_del_canal(&mut self) {
        if self.en_canal.take().is_some_and(|c| ahora() < c.2) {
            let r = self.orden(orden::QUEDARSE_EN_CANAL, &hc::quedarse(None, 0));
            self.intentar("soltar el canal", r);
        }
    }

    /// Una trama de gestión del servicio, con la cabecera de cuatro direcciones
    /// que espera el firmware.
    fn enviar_gestion(&mut self, bss: u8, t: &[u8], marca: u32) -> Result<(), ErrorTx> {
        let (Some(cabeza), Some(cuerpo)) = (t.get(..CABECERA_GESTION), t.get(CABECERA_GESTION..)) else {
            return Err(ErrorTx::Medida);
        };
        if t.len() > 1600 {
            return Err(ErrorTx::Medida);
        }
        let control = cabeza.first().copied().unwrap_or(0);
        if control & 0x0C != 0 {
            return Err(ErrorTx::NoSoportado);
        }
        if bss == hc::BSS_ESTACION
            && control >> 4 == AUTENTICACION
            && let Some(bssid) = hc::mac_en(cabeza, 16)
            && let Err(f) = self.avisar_gestion().and_then(|()| self.ir_al_canal(bssid))
        {
            self.diario.avisar(format!("preparar la autenticación: {}", f.texto));
            return Err(ErrorTx::Desconocida);
        }
        // Lo que sigue al tipo y al control: el largo y la trama.
        let entera = (cuerpo.len() + CABECERA_CUATRO) as u16;
        let mut p = Vec::with_capacity(DESCRIPTOR_ENVIO + 16 + t.len());
        p.extend_from_slice(&[bss, 0]);
        p.extend_from_slice(&entera.saturating_add(2).to_le_bytes());
        p.extend_from_slice(&(DESCRIPTOR_ENVIO as u16 + 8).to_le_bytes());
        p.extend_from_slice(&PAQUETE_GESTION.to_le_bytes());
        p.extend_from_slice(&[0; 4]);
        // La prioridad más alta.
        p.push(7);
        p.resize(DESCRIPTOR_ENVIO, 0);
        p.extend_from_slice(&u32::from(PAQUETE_GESTION).to_le_bytes());
        p.extend_from_slice(&[0; 4]);
        p.extend_from_slice(&entera.to_le_bytes());
        p.extend_from_slice(cabeza);
        p.extend_from_slice(&DIFUSION);
        p.extend_from_slice(cuerpo);
        if self.dormido {
            self.despertar().map_err(|_| ErrorTx::Ausente)?;
        }
        self.t.transmitir(&p, marca)
    }

    /// Una trama de gestión que entrega el firmware.
    fn gestion_recibida(&mut self, bss: u8, d: &[u8]) {
        let largo = usize::from(hc::le16(d, 2));
        let donde = usize::from(hc::le16(d, 4));
        // Delante de la trama va su largo.
        let Some(t) = d.get(donde..donde.saturating_add(largo)).and_then(|p| p.get(2..)) else {
            self.contadores.rx_errores = self.contadores.rx_errores.wrapping_add(1);
            return;
        };
        let (Some(cabeza), Some(cuerpo)) = (t.get(..CABECERA_GESTION), t.get(CABECERA_CUATRO..)) else { return };
        let control = cabeza.first().copied().unwrap_or(0);
        // El punto de acceso propio lo lleva el firmware.
        if bss != hc::BSS_ESTACION || control & 0x0C != 0 {
            return;
        }
        let (Some(origen), Some(interfaz)) = (hc::mac_en(cabeza, 10), self.interfaz_de(bss)) else { return };
        match control >> 4 {
            AUTENTICACION => {
                let trama = [cabeza, cuerpo].concat();
                let ruido = hc::u8_en(d, 13) as i8;
                self.tramas.push(Trama {
                    datos: trama,
                    formato: Formato::Dot11,
                    interfaz: Some(interfaz),
                    mhz: self.redes.iter().find(|r| r.bssid == origen).map_or(0, |r| r.mhz),
                    senal: (hc::u8_en(d, 12) as i8).saturating_add(ruido),
                    ruido,
                    ..Trama::default()
                });
            }
            DESAUTENTICACION | DISOCIACION if self.conexion.as_ref().is_some_and(|c| c.bssid == origen) => {
                self.desconectada(hc::le16(cuerpo, 0));
            }
            _ => {}
        }
    }

    // --- Recuperación -------------------------------------------------------------------------------

    /// Olvida todo lo puesto en el firmware y avisa lo que se corta.
    fn olvidar(&mut self) {
        self.pendiente = None;
        self.cola.clear();
        self.guardado = Recogido::default();
        self.fin_de_busqueda(true);
        self.fallar_conexion(1);
        self.desconectada(1);
        self.conexion = None;
        self.sae = None;
        self.gestion_avisada = false;
        self.en_canal = None;
        self.punto = None;
        self.estaciones.clear();
        self.reorden.olvidar();
        self.agregaciones.clear();
        self.dormido = false;
        self.ahorra = false;
    }

    fn recargar(&mut self) -> Result<(), Fallo> {
        self.t.reiniciar(&mut self.diario)?;
        self.preparar()?;
        // Las interfaces que había vuelven a ponerse.
        for (antes, modo) in [(self.estacion.take(), Modo::Estacion), (self.ap.take(), Modo::PuntoAcceso)] {
            if let Some((id, mac)) = antes {
                self.poner_interfaz(&Interfaz { id, modo, mac, multienlace: false })?;
            }
        }
        Ok(())
    }

    fn caida(&mut self, porque: String) {
        self.diario.avisar(format!("el firmware se cayó: {porque}"));
        self.olvidar();
        if self.caidas >= MAX_CAIDAS {
            self.diario.avisar("se cayó demasiadas veces: no se vuelve a cargar");
            return;
        }
        self.caidas += 1;
        match self.recargar() {
            Ok(()) => self.eventos.push(Evento::Rearrancado { motivo: porque }),
            Err(f) => self.diario.avisar(format!("no se pudo volver a cargar: {}", f.texto)),
        }
    }

    fn lista(&self) -> Result<(), Fallo> {
        if self.suspendida {
            return Err(Fallo::nuevo(Causa::Suspendido, "el aparato está suspendido"));
        }
        if self.t.ausente() {
            return Err(Fallo::ausente("la tarjeta"));
        }
        Ok(())
    }

    /// Manda la orden de asociarse con `red`; contesta con `Evento::Conectada`.
    fn asociar_con(&mut self, que: &Conectar, red: Red, mlme: bool) -> Result<(), Fallo> {
        self.salir_del_canal();
        let s = &que.seguridad;
        if let Some((indice, clave)) = &que.wep {
            let k = hc::NuevaClave {
                clase: hc::ClaseClave::Wep,
                clave,
                indice: *indice,
                mac: DIFUSION,
                grupo: true,
                rsc: 0,
                usada: true,
            };
            self.orden(orden::CLAVES, &hc::clave(&k, self.eq.claves_nuevas, false))?;
            self.filtro |= control_mac::WEP;
        } else {
            self.filtro &= !control_mac::WEP;
        }
        self.poner_filtro()?;
        let ht = (self.eq.capacidades & hc::capacidad::N != 0 && que.wep.is_none() && s.pareja != Some(Cifrado::Tkip))
            .then(|| self.eq.capacidad_ht(true));
        let eq = self.eq;
        let cuerpo = hc::asociar(&hc::Asociacion {
            red: &red,
            ssid: &que.ssid,
            elementos: &que.elementos,
            clave_compartida: que.clave_compartida,
            ht,
            vht: eq.con_vht().then_some(&eq),
            mlme_del_equipo: mlme,
            sae: s.akm.is_some_and(|a| a.es_sae()),
        });
        self.conexion = Some(Conexion {
            interfaz: que.interfaz,
            bssid: red.bssid,
            mhz: red.mhz,
            pedidos: que.elementos.clone(),
            cifrada: s.akm.is_some(),
            ht: ht.is_some() && red.elemento(45).is_some(),
            conectada: false,
            mlme,
        });
        self.encolar(orden::ASOCIAR, hc::BSS_ESTACION, cuerpo, Que::Asociar);
        Ok(())
    }

    fn bits_clave(cifrado: Cifrado) -> Option<hc::ClaseClave> {
        match cifrado {
            Cifrado::Wep40 | Cifrado::Wep104 => Some(hc::ClaseClave::Wep),
            Cifrado::Tkip => Some(hc::ClaseClave::Tkip),
            Cifrado::Ccmp128 => Some(hc::ClaseClave::Ccmp),
            Cifrado::BipCmac128 => Some(hc::ClaseClave::Gestion),
            _ => None,
        }
    }

    /// La dirección de la estación que el servicio numera así.
    fn direccion_de(&self, bss: u8, id: u16) -> Result<Mac, Fallo> {
        match bss {
            hc::BSS_PUNTO => self.estaciones.iter().find(|e| e.id == Some(id)).map(|e| e.mac),
            _ => self.conexion.as_ref().map(|c| c.bssid),
        }
        .ok_or_else(|| Fallo::nuevo(Causa::Argumento, "no se sabe de qué estación es la clave"))
    }
}

impl Comun for Mwifiex {
    fn describir(&self) -> String {
        format!(
            "{}; {}; flujos {}; {}{}",
            self.chip(),
            self.t.describir(),
            self.eq.flujos(),
            if self.eq.claves_nuevas { "claves nuevas" } else { "claves de la primera versión" },
            if self.dormido { "; dormido" } else { "" },
        )
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.t.ausente()
    }

    fn suspender(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        if self.conexion.is_some() || self.punto.is_some() {
            notas.push(String::from("la red se corta al suspender y se rehace al volver"));
        }
        // Motivo 3: la estación se va.
        if let Some((id, _)) = self.estacion
            && let Err(f) = self.desconectar(id, 3)
        {
            self.diario.avisar(format!("desconectarse antes de suspender: {}", f.texto));
        }
        if let Err(f) = self.bajar_punto() {
            self.diario.avisar(format!("bajar el punto de acceso antes de suspender: {}", f.texto));
        }
        self.olvidar();
        notas.extend(self.t.suspender());
        self.suspendida = true;
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        let perdido = self.t.reanudar(&mut self.diario)?;
        self.suspendida = false;
        if perdido {
            self.recargar()?;
        }
        // Lo que se cortó al suspender se entrega ahora.
        self.avisos.avisar(AVISO_PENDIENTE, [0; 4])?;
        let mut notas = Vec::new();
        if perdido {
            notas.push(String::from("el firmware se volvió a cargar"));
        }
        Ok(Reanudacion { retomado: !perdido, perdidas: 0, notas })
    }
}

impl ControladorWifi for Mwifiex {
    fn chip(&self) -> String {
        let v = self.eq.version.to_le_bytes();
        format!("Marvell {} (firmware {}.{}.{}.p{}, {})", self.nombre, v[2], v[1], v[0], v[3], self.t.firmware())
    }

    fn mac(&self) -> Mac {
        self.eq.mac
    }

    fn capacidades(&self) -> Capacidades {
        self.capacidades.clone()
    }

    fn encender(&mut self) -> Result<(), Fallo> {
        self.lista()?;
        self.poner_filtro()
    }

    fn apagar(&mut self) -> Result<(), Fallo> {
        self.lista()?;
        for (id, _) in [self.ap, self.estacion].into_iter().flatten() {
            self.quitar_interfaz(id)?;
        }
        // Sin recibir ni enviar.
        self.orden(orden::CONTROL_MAC, &control_mac::ETHERNET_II.to_le_bytes()).map(drop)
    }

    fn atender(&mut self, numero: u32, paquete: &Paquete) -> Novedades {
        let mut n = Novedades::default();
        if self.suspendida {
            return n;
        }
        let mut r = Recogido::default();
        self.t.atender(numero, paquete.datos[0], &mut r);
        self.recoger(r, &mut n);
        n
    }

    fn revisar(&mut self) -> Novedades {
        let mut n = Novedades::default();
        if self.suspendida {
            return n;
        }
        let mut r = Recogido::default();
        self.t.revisar(&mut r);
        let t = ahora();
        if let Some(p) = self.pendiente.take_if(|p| t > p.plazo) {
            self.diario.avisar(format!("la orden {:#06x} no se contestó", p.codigo));
            self.abandonar(p.que);
        }
        if self.busqueda.as_ref().is_some_and(|b| t > b.plazo) {
            self.diario.avisar("la búsqueda no terminó a tiempo");
            self.fin_de_busqueda(true);
        }
        self.recoger(r, &mut n);
        n
    }

    fn transmitir(&mut self, envio: &Envio<'_>) -> Result<(), ErrorTx> {
        if self.suspendida {
            return Err(ErrorTx::Suspendido);
        }
        let bss = self.bss_de(envio.interfaz).map_err(|_| ErrorTx::Desconocida)?;
        if envio.formato == Formato::Dot11 {
            return self.enviar_gestion(bss, envio.datos, envio.marca);
        }
        if envio.formato != Formato::Ethernet {
            return Err(ErrorTx::NoSoportado);
        }
        let trama = envio.datos;
        if trama.len() < 14 || trama.len() > 1518 {
            return Err(ErrorTx::Medida);
        }
        let tid = envio.tid.unwrap_or(match envio.acceso {
            Acceso::Fondo => 1,
            Acceso::Normal => 0,
            Acceso::Video => 5,
            Acceso::Voz => 6,
        }) & 7;
        let Some(destino) = hc::mac_en(trama, 0) else { return Err(ErrorTx::Medida) };
        let mut agregar_a = None;
        if bss == hc::BSS_PUNTO {
            if let Some(e) = self.estaciones.iter_mut().find(|e| e.mac == destino) {
                e.id = envio.estacion;
                agregar_a = e.ht.then_some(e.mac);
            }
        } else if let Some(c) = &self.conexion {
            agregar_a = (c.conectada && c.ht).then_some(c.bssid);
        }
        self.enviar(bss, trama, tid, envio.marca)?;
        self.contadores.tx_tramas = self.contadores.tx_tramas.wrapping_add(1);
        self.contadores.tx_bytes = self.contadores.tx_bytes.wrapping_add(trama.len() as u64);
        // Las del saludo de claves no se agregan.
        if let Some(par) = agregar_a
            && trama.get(12..14) != Some(&[0x88, 0x8E][..])
        {
            self.contar_para_agregar(par, tid);
        }
        Ok(())
    }

    fn poner_interfaz(&mut self, interfaz: &Interfaz) -> Result<(), Fallo> {
        self.lista()?;
        let (bss, conexion, puesta) = match interfaz.modo {
            Modo::Estacion => (hc::BSS_ESTACION, hc::CONEXION_ESTACION, self.estacion),
            Modo::PuntoAcceso => (hc::BSS_PUNTO, hc::CONEXION_PUNTO, self.ap),
            Modo::Monitor => return Err(Fallo::no_soportado("el modo monitor en este firmware")),
        };
        if puesta.is_some_and(|p| p.0 != interfaz.id) {
            return Err(Fallo::no_soportado("dos interfaces del mismo modo a la vez"));
        }
        self.orden_en(orden::MODO_BSS, bss, &[conexion])?;
        let mut mac = if interfaz.mac == [0; 6] { self.eq.mac } else { interfaz.mac };
        // Las dos no pueden ir con la misma dirección: la del punto se marca local.
        if bss == hc::BSS_PUNTO && self.estacion.is_some_and(|e| e.1 == mac) {
            mac[0] |= 2;
            mac[5] ^= 0x40;
        }
        let mut d = Vec::from(accion::PONER.to_le_bytes());
        d.extend_from_slice(&mac);
        self.orden_en(orden::DIRECCION_MAC, bss, &d)?;
        self.orden_en(orden::CONTROL_MAC, bss, &self.filtro.to_le_bytes())?;
        if bss == hc::BSS_ESTACION {
            self.mac = mac;
            self.estacion = Some((interfaz.id, mac));
        } else {
            self.ap = Some((interfaz.id, mac));
        }
        Ok(())
    }

    fn quitar_interfaz(&mut self, id: u8) -> Result<(), Fallo> {
        let bss = self.bss_de(id)?;
        if self.busqueda.as_ref().is_some_and(|b| b.interfaz == id) {
            self.busqueda = None;
        }
        if bss == hc::BSS_PUNTO {
            self.bajar_punto()?;
            self.ap = None;
        } else {
            self.desconectar(id, 3)?;
            self.estacion = None;
        }
        Ok(())
    }

    fn buscar(&mut self, que: &Buscar) -> Result<(), Fallo> {
        self.lista()?;
        self.bss_de(que.interfaz)?;
        if self.busqueda.is_some() {
            return Err(Fallo::nuevo(Causa::Lleno, "ya hay una búsqueda en marcha"));
        }
        let propios = self.capacidades.bandas.iter().flat_map(|b| &b.canales);
        let pedidos: Vec<(u16, bool)> = if que.canales.is_empty() {
            propios.map(|c| (c.mhz, c.limites & limite::SOLO_ESCUCHAR == 0)).collect()
        } else {
            let propios: Vec<u16> = propios.map(|c| c.mhz).collect();
            que.canales.iter().copied().filter(|c| propios.contains(&c.0)).collect()
        };
        let canales: Vec<hc::CanalBuscado> = pedidos
            .iter()
            .filter_map(|&(mhz, sondear)| {
                Some(hc::CanalBuscado { banda: u8::from(mhz >= 3000), numero: numero_de(mhz)?, escuchar: !sondear })
            })
            .collect();
        if canales.is_empty() {
            return Err(Fallo::no_soportado("ninguno de los canales pedidos"));
        }
        let lote = if self.t.busqueda_extendida() { hc::CANALES_EXTENDIDA } else { hc::CANALES_CORTA };
        self.busqueda = Some(Busqueda {
            interfaz: que.interfaz,
            lotes: canales.chunks(lote).map(<[hc::CanalBuscado]>::to_vec).collect(),
            nombres: que.nombres.iter().take(4).cloned().collect(),
            // El firmware pide por cualquiera con ceros, no con la difusión.
            bssid: if que.bssid == DIFUSION { [0; 6] } else { que.bssid },
            activa_ms: que.activa_ms,
            pasiva_ms: que.pasiva_ms,
            plazo: ahora().saturating_add(PLAZO_BUSQUEDA_NS),
        });
        self.siguiente_lote();
        Ok(())
    }

    fn cancelar_busqueda(&mut self, interfaz: u8) -> Result<(), Fallo> {
        self.bss_de(interfaz)?;
        // Lo que el firmware tenga en marcha termina solo y ya no se mira.
        self.fin_de_busqueda(true);
        self.avisos.avisar(AVISO_PENDIENTE, [0; 4])
    }

    fn conectar(&mut self, que: &Conectar) -> Result<(), Fallo> {
        self.lista()?;
        if self.bss_de(que.interfaz)? != hc::BSS_ESTACION {
            return Err(Fallo::nuevo(Causa::Argumento, "la interfaz no es de estación"));
        }
        let s = &que.seguridad;
        let sae = s.akm.is_some_and(|a| a.es_sae());
        match s.akm {
            Some(a) if (a.es_sae() || a.es_ft()) && !self.autentica() => {
                return Err(Fallo::no_soportado("WPA3 (SAE) y la transición rápida (802.11r) en este firmware"));
            }
            Some(Akm::SuiteB192) => return Err(Fallo::no_soportado("la suite de 192 bits")),
            _ => {}
        }
        // La pedida, o la que mejor se oiga con ese nombre.
        let red = if que.bssid == [0; 6] {
            self.redes.iter().filter(|r| r.elemento(0) == Some(&que.ssid[..])).max_by_key(|r| r.senal)
        } else {
            self.redes.iter().find(|r| r.bssid == que.bssid)
        }
        .cloned()
        .ok_or_else(|| Fallo::nuevo(Causa::Argumento, "la red no está en lo último que se oyó: hay que buscar de nuevo"))?;
        self.desconectar(que.interfaz, 3)?;
        // Con SAE, primero autentica el servicio; con una PMKSA no hace falta.
        if sae && que.pmkid.is_none() {
            self.avisar_gestion()?;
            let akm = s.akm.unwrap_or(Akm::Sae);
            self.eventos.push(Evento::PideAutenticar { interfaz: que.interfaz, bssid: red.bssid, ssid: que.ssid.clone(), akm });
            self.sae = Some(Box::new((que.clone(), red)));
            return self.avisos.avisar(AVISO_PENDIENTE, [0; 4]);
        }
        // Los elementos de la transición rápida dicen que el servicio ya
        // autenticó con el punto nuevo.
        let mlme = hc::elementos(&que.elementos).any(|e| e.0 == 55);
        self.asociar_con(que, red, mlme)
    }

    fn autenticada(&mut self, interfaz: u8, bssid: Mac, estado: u16, _pmkid: Option<[u8; 16]>, _pmk: &[u8]) -> Result<(), Fallo> {
        self.lista()?;
        self.bss_de(interfaz)?;
        let Some(pedida) = self.sae.take_if(|p| p.1.bssid == bssid) else { return Ok(()) };
        let (que, red) = *pedida;
        if estado == 0 {
            // Las claves las acuerda el servicio con el saludo de 4 vías.
            return self.asociar_con(&que, red, true);
        }
        self.salir_del_canal();
        self.eventos.push(Evento::Conectada {
            interfaz,
            estado,
            bssid,
            mhz: red.mhz,
            pedidos: que.elementos,
            respuesta: Vec::new(),
            autorizada: false,
            itinerancia: false,
        });
        self.avisos.avisar(AVISO_PENDIENTE, [0; 4])
    }

    fn desconectar(&mut self, interfaz: u8, motivo: u16) -> Result<(), Fallo> {
        if self.bss_de(interfaz)? != hc::BSS_ESTACION {
            return Ok(());
        }
        self.sae = None;
        let Some(c) = self.conexion.take() else { return Ok(()) };
        self.olvidar_par(c.bssid);
        let mut d = Vec::from(c.bssid);
        d.extend_from_slice(&motivo.to_le_bytes());
        self.orden(orden::DESAUTENTICAR, &d).map(drop)
    }

    /// Sin control de puertos en el firmware: lo cierra el servicio con las
    /// claves.
    fn autorizar(&mut self, interfaz: u8, _mac: Mac, _si: bool) -> Result<(), Fallo> {
        self.bss_de(interfaz).map(drop)
    }

    fn punto_firmware(&mut self, interfaz: u8, que: Option<&PuntoFirmware>) -> Result<(), Fallo> {
        self.lista()?;
        if self.bss_de(interfaz)? != hc::BSS_PUNTO {
            return Err(Fallo::nuevo(Causa::Argumento, "la interfaz no es de punto de acceso"));
        }
        self.bajar_punto()?;
        let Some(que) = que else { return Ok(()) };
        self.levantar_punto(que).map_err(|f| f.en("levantar el punto de acceso"))
    }

    fn expulsar(&mut self, interfaz: u8, mac: Mac, motivo: u16) -> Result<(), Fallo> {
        if self.bss_de(interfaz)? != hc::BSS_PUNTO {
            return Err(Fallo::nuevo(Causa::Argumento, "la interfaz no es de punto de acceso"));
        }
        self.olvidar_estacion(mac);
        let mut d = Vec::from(mac);
        d.extend_from_slice(&motivo.to_le_bytes());
        self.orden_en(orden::AP_EXPULSAR, hc::BSS_PUNTO, &d).map(drop)
    }

    fn poner_clave(&mut self, clave: &Clave) -> Result<UsoClave, Fallo> {
        let bss = self.bss_de(clave.interfaz)?;
        let clase = Mwifiex::bits_clave(clave.cifrado)
            .ok_or_else(|| Fallo::no_soportado(&format!("el cifrado {:?} en este firmware", clave.cifrado)))?;
        let mac = match clave.estacion {
            Some(id) => self.direccion_de(bss, id)?,
            None => DIFUSION,
        };
        let k = hc::NuevaClave {
            clase,
            clave: &clave.clave,
            indice: clave.indice,
            mac,
            grupo: clave.estacion.is_none(),
            rsc: clave.rsc,
            usada: clave.para_enviar,
        };
        let cuerpo = hc::clave(&k, self.eq.claves_nuevas, bss == hc::BSS_PUNTO);
        self.orden_en(orden::CLAVES, bss, &cuerpo)?;
        Ok(UsoClave::default())
    }

    fn quitar_clave(&mut self, interfaz: u8, estacion: Option<u16>, _enlace: u8, indice: u8) -> Result<(), Fallo> {
        let bss = self.bss_de(interfaz)?;
        let mac = match estacion {
            // Si la estación ya se fue, el firmware tiró sus claves.
            Some(id) => match self.direccion_de(bss, id) {
                Ok(m) => m,
                Err(_) => return Ok(()),
            },
            None => DIFUSION,
        };
        self.orden_en(orden::CLAVES, bss, &hc::quitar_clave(indice, mac, self.eq.claves_nuevas)).map(drop)
    }

    fn ahorro(&mut self, interfaz: u8, como: &Ahorro) -> Result<(), Fallo> {
        if self.bss_de(interfaz)? != hc::BSS_ESTACION {
            return Err(Fallo::no_soportado("el ahorro de un punto de acceso"));
        }
        // Encender (0xFF) o apagar (0xFE) el ahorro de estación (bit 4).
        let mut d = Vec::from(if como.activo { 0x00FFu16 } else { 0x00FE }.to_le_bytes());
        d.extend_from_slice(&0x0010u16.to_le_bytes());
        if como.activo {
            // Tramas nulas, DTIM saltados, balizas perdidas, escucha, ad hoc,
            // modo y milisegundos antes de dormir.
            let dtim = u16::from(como.dormir_dtims.max(1));
            let mut p = Vec::with_capacity(14);
            for v in [0, dtim, 5, 0, 0, 1, como.espera_ms.max(50)] {
                p.extend_from_slice(&v.to_le_bytes());
            }
            hc::poner(&mut d, hc::tlv::DORMIR, &p);
        }
        self.ahorra = como.activo;
        self.orden(orden::AHORRO, &d).map(drop)
    }

    fn fijar_region(&mut self, region: &Region) -> Result<(), Fallo> {
        self.lista()?;
        if region.pais == *b"00" {
            return Ok(());
        }
        // El país y, por cada tramo seguido de canales: primero, cuántos y dBm.
        let mut d = vec![region.pais[0], region.pais[1], b' '];
        let mut tramos: Vec<(u8, u8, i8)> = Vec::new();
        for c in region.canales.iter().filter(|c| c.limites & limite::APAGADO == 0 && c.mhz < 5900) {
            let Some(n) = numero_de(c.mhz) else { continue };
            let paso = if c.mhz < 3000 { 1 } else { 4 };
            match tramos.last_mut() {
                Some(t) if t.2 == c.potencia_max && u16::from(t.0) + u16::from(t.1) * paso == u16::from(n) => t.1 += 1,
                _ => tramos.push((n, 1, c.potencia_max)),
            }
        }
        // El elemento admite 83 tramos.
        for t in tramos.iter().take(83) {
            d.extend_from_slice(&[t.0, t.1, t.2 as u8]);
        }
        let mut cuerpo = Vec::from(accion::PONER.to_le_bytes());
        hc::poner(&mut cuerpo, hc::tlv::PAIS, &d);
        self.orden(orden::DOMINIO, &cuerpo).map(drop)
    }

    /// En dBm, dentro de lo que admite la radio.
    fn fijar_potencia(&mut self, interfaz: u8, dbm: i8) -> Result<(), Fallo> {
        self.lista()?;
        let bss = self.bss_de(interfaz)?;
        // Acción «leer»: responde el nivel actual, el máximo y el mínimo.
        let r = self.orden_en(orden::POTENCIA_RF, bss, &[0; 6])?;
        let (maxima, minima) = (hc::u8_en(&r, 4) as i8, hc::u8_en(&r, 5) as i8);
        let dbm = if maxima > minima { dbm.clamp(minima, maxima) } else { dbm.max(0) };
        self.orden_en(orden::POTENCIA_ENVIO, bss, &hc::potencia(dbm)).map(drop)
    }

    fn medidas(&mut self, _estacion: u16) -> Option<MedidasEstacion> {
        if !self.conexion.as_ref().is_some_and(|c| c.conectada) || self.suspendida {
            return None;
        }
        // Acción «leer» y sobre cuántas tramas y balizas se promedia.
        let mut d = [0u8; 32];
        d[2] = 8;
        d[4] = 8;
        let r = self.orden(orden::SENAL, &d).ok()?;
        let de_balizas = hc::le16(&r, 18) as i16;
        let de_datos = hc::le16(&r, 10) as i16;
        let senal = if de_balizas != 0 { de_balizas } else { de_datos };
        Some(MedidasEstacion { senal: senal.clamp(-127, 0) as i8, ..MedidasEstacion::default() })
    }

    fn contadores(&self) -> Contadores {
        self.contadores.clone()
    }
}
