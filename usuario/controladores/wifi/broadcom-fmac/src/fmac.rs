//! El controlador: traduce lo que pide el servicio a órdenes del firmware y lo
//! que el firmware cuenta a tramas y eventos. No sabe por qué bus va.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use biblioteca::llamada::azar_obtener;
use biblioteca::tiempo::monotonico;

use controlador::familias::Comun;
use controlador::familias::wifi::*;
use controlador::modulo::Diario;
use controlador::Fallo;

use crate::eventos::{self, Aviso};
use crate::transporte::{Recogido, Transporte};
use crate::wl::{self, Codigo};

/// Lo que se espera una búsqueda y una conexión antes de darlas por perdidas.
const PLAZO_BUSQUEDA_NS: i64 = 20_000_000_000;
const PLAZO_CONEXION_NS: i64 = 12_000_000_000;
/// Veces seguidas que se vuelve a cargar un firmware que se cae.
const MAX_CAIDAS: u32 = 3;

struct Conexion {
    interfaz: u8,
    bssid: Mac,
    mhz: u16,
    /// El firmware hace el saludo de claves.
    saluda: bool,
    unida: bool,
    saludo_hecho: bool,
    conectada: bool,
    plazo: i64,
}

#[derive(Default)]
struct Firmware {
    version: String,
    codigo_ac: bool,
    busqueda: u16,
    suplicante: bool,
    sae: bool,
    sae_externa: bool,
}

pub struct Fmac {
    t: Box<dyn Transporte>,
    diario: Diario,
    cyw: bool,
    wcc: bool,
    fw: Firmware,
    mac: Mac,
    capacidades: Capacidades,
    encendida: bool,
    suspendida: bool,
    interfaz: Option<(u8, Modo)>,
    conexion: Option<Conexion>,
    busqueda: Option<(u8, u16, i64)>,
    sync: u16,
    /// El punto con que el servicio está haciendo SAE.
    sae: Option<(Mac, Vec<u8>)>,
    ap_activo: bool,
    paquete_gestion: u32,
    eventos: Vec<Evento>,
    contadores: Contadores,
    caidas: u32,
}

fn ahora() -> i64 {
    monotonico() as i64
}

fn texto_de(d: &[u8]) -> String {
    let fin = d.iter().position(|&b| b == 0).unwrap_or(d.len());
    String::from_utf8_lossy(d.get(..fin).unwrap_or(&[])).replace('\n', " ").trim().to_string()
}

/// El elemento RSN (48) o el WPA de Microsoft dentro de los de la asociación.
fn elemento_de_seguridad(elementos: &[u8], wpa1: bool) -> Option<&[u8]> {
    let mut resto = elementos;
    while let [id, largo, ..] = *resto {
        let todo = resto.get(..2 + usize::from(largo))?;
        let vale = if wpa1 { id == 221 && todo.get(2..6) == Some(&[0x00, 0x50, 0xF2, 0x01]) } else { id == 48 };
        if vale {
            return Some(todo);
        }
        resto = resto.get(todo.len()..)?;
    }
    None
}

impl Fmac {
    pub fn nuevo(t: Box<dyn Transporte>, cyw: bool, wcc: bool, diario: Diario) -> Result<Fmac, Fallo> {
        let mut f = Fmac {
            t,
            diario,
            cyw,
            wcc,
            fw: Firmware::default(),
            mac: [0; 6],
            capacidades: Capacidades::default(),
            encendida: false,
            suspendida: false,
            interfaz: None,
            conexion: None,
            busqueda: None,
            sync: 0x1234,
            sae: None,
            ap_activo: false,
            paquete_gestion: 1,
            eventos: Vec::new(),
            contadores: Contadores::default(),
            caidas: 0,
        };
        f.preparar().map_err(|e| e.en("preparar el firmware"))?;
        Ok(f)
    }

    // --- Órdenes -----------------------------------------------------------------------------

    fn poner(&mut self, orden: u32, datos: &[u8]) -> Result<(), Fallo> {
        self.t.orden(orden, true, datos, 0).map(|_| ())
    }

    fn poner_u32(&mut self, orden: u32, valor: u32) -> Result<(), Fallo> {
        self.poner(orden, &valor.to_le_bytes())
    }

    fn leer(&mut self, orden: u32, largo: usize) -> Result<Vec<u8>, Fallo> {
        self.t.orden(orden, false, &vec![0u8; largo], largo)
    }

    fn var_leer(&mut self, nombre: &str, entrada: &[u8], largo: usize) -> Result<Vec<u8>, Fallo> {
        let mut datos = wl::variable(nombre, entrada);
        datos.resize(datos.len().max(largo), 0);
        self.t.orden(wl::LEER_VAR, false, &datos, largo).map_err(|f| f.en(nombre))
    }

    fn var_u32(&mut self, nombre: &str) -> Result<u32, Fallo> {
        let r = self.var_leer(nombre, &[], 4)?;
        wl::le32(&r, 0).ok_or_else(|| Fallo::protocolo(format!("{nombre}: respuesta corta")))
    }

    fn var_poner(&mut self, nombre: &str, datos: &[u8]) -> Result<(), Fallo> {
        self.poner(wl::ESCRIBIR_VAR, &wl::variable(nombre, datos)).map_err(|f| f.en(nombre))
    }

    fn var_poner_u32(&mut self, nombre: &str, valor: u32) -> Result<(), Fallo> {
        self.var_poner(nombre, &valor.to_le_bytes())
    }

    /// Algo que conviene pero sin lo que se puede seguir: queda en el diario.
    fn intentar(&mut self, resultado: Result<(), Fallo>) {
        if let Err(f) = resultado {
            self.diario.anotar(f.texto);
        }
    }

    // --- Arranque ----------------------------------------------------------------------------

    fn preparar(&mut self) -> Result<(), Fallo> {
        let r = self.var_leer("cur_etheraddr", &[], 6)?;
        let mut mac: Mac = r.get(..6).and_then(|m| m.try_into().ok()).ok_or_else(|| Fallo::protocolo("dirección corta"))?;
        // La dirección de relleno del firmware sin NVRAM de la placa.
        if mac == [0x00, 0x90, 0x4c, 0xc5, 0x12, 0x38] || mac == [0; 6] {
            azar_obtener(&mut mac).map_err(|e| Fallo::sistema("azar para la dirección", e))?;
            mac[0] = (mac[0] & 0xFC) | 0x02;
            self.var_poner("cur_etheraddr", &mac)?;
            self.diario.avisar("la tarjeta no trae dirección propia: se usa una al azar");
        }
        self.mac = mac;
        self.cargar_clm()?;
        if let Ok(v) = self.var_leer("ver", &[], 256) {
            self.fw.version = texto_de(&v);
            self.diario.anotar(format!("firmware: {}", self.fw.version));
        }
        if let Ok(v) = self.var_leer("clmver", &[], 256) {
            self.diario.anotar(format!("CLM: {}", texto_de(&v)));
        }
        let r = self.var_poner_u32("mpc", 1);
        self.intentar(r);
        for (orden, ms) in [(wl::TIEMPO_CANAL, 40), (wl::TIEMPO_SIN_UNIR, 40)] {
            let r = self.poner_u32(orden, ms);
            self.intentar(r);
        }
        let capacidades = self.var_leer("cap", &[], 768).map(|c| texto_de(&c)).unwrap_or_default();
        self.diario.anotar(format!("sabe: {capacidades}"));
        let tiene = |nombre: &str| capacidades.split(' ').any(|c| c == nombre);
        self.fw.suplicante = self.var_u32("sup_wpa").is_ok();
        self.fw.sae_externa = self.cyw && tiene("sae_ext");
        self.fw.sae = !self.fw.sae_externa && self.fw.suplicante && tiene("sae");
        let io = self.leer(wl::VERSION, 4)?;
        self.fw.codigo_ac = match wl::le32(&io, 0) {
            Some(1) => false,
            Some(2) => true,
            otro => return Err(Fallo::protocolo(format!("codificación de canales desconocida: {otro:?}"))),
        };
        self.fw.busqueda = self.version_de_busqueda();
        self.pedir_eventos()?;
        // El firmware no cambia de punto por su cuenta: eso lo decide el servicio.
        let r = self.var_poner_u32("roam_off", 1);
        self.intentar(r);
        self.medir_capacidades()?;
        Ok(())
    }

    /// Los parámetros de búsqueda que entiende: 1 si no lo dice.
    fn version_de_busqueda(&mut self) -> u16 {
        let Ok(r) = self.var_leer("scan_ver", &[], 6) else { return 1 };
        let mayor = wl::le16(&r, 4).unwrap_or(0);
        let v = if mayor != 0 { mayor } else { wl::le16(&r, 0).unwrap_or(1) };
        if (1..=4).contains(&v) { v } else { 1 }
    }

    /// Carga la tabla regulatoria del chip, en trozos.
    fn cargar_clm(&mut self) -> Result<(), Fallo> {
        const INICIO: u16 = 0x2;
        const FIN: u16 = 0x4;
        const VERSION_CARGA: u16 = 1 << 12;
        let Some((nombre, datos)) = self.t.clm() else {
            self.diario.anotar("sin archivo CLM: puede haber menos canales y menos potencia");
            return Ok(());
        };
        let total = datos.len().div_ceil(1400);
        for (i, trozo) in datos.chunks(1400).enumerate() {
            let mut marcas = VERSION_CARGA;
            if i == 0 {
                marcas |= INICIO;
            }
            if i + 1 == total {
                marcas |= FIN;
            }
            let mut d = Vec::with_capacity(12 + trozo.len());
            d.extend_from_slice(&marcas.to_le_bytes());
            d.extend_from_slice(&2u16.to_le_bytes());
            d.extend_from_slice(&(trozo.len() as u32).to_le_bytes());
            d.extend_from_slice(&0u32.to_le_bytes());
            d.extend_from_slice(trozo);
            self.var_poner("clmload", &d).map_err(|f| f.en(&format!("cargar {nombre}, trozo {i}")))?;
        }
        let estado = self.var_u32("clmload_status")?;
        if estado != 0 {
            return Err(Fallo::protocolo(format!("el chip rechazó {nombre}: estado {estado}")));
        }
        self.diario.anotar(format!("{nombre} cargado"));
        Ok(())
    }

    fn pedir_eventos(&mut self) -> Result<(), Fallo> {
        let largo = if self.fw.sae_externa { 25 } else { 16 };
        let mut mascara = vec![0u8; largo];
        let propios: &[u32] = if self.fw.sae_externa { &[eventos::PIDE_SAE, eventos::TRAMA_SAE] } else { &[] };
        for &codigo in eventos::PEDIDOS.iter().chain(propios) {
            if let Some(byte) = mascara.get_mut((codigo / 8) as usize) {
                *byte |= 1 << (codigo % 8);
            }
        }
        if self.fw.sae_externa {
            // Versión 1, fijar la máscara entera, largo.
            let mut d = vec![1, 3, largo as u8, 0];
            d.extend_from_slice(&mascara);
            self.var_poner("event_msgs_ext", &d)
        } else {
            self.var_poner("event_msgs", &mascara)
        }
    }

    fn medir_capacidades(&mut self) -> Result<(), Fallo> {
        let lista = self.var_leer("chanspecs", &[], 2048)?;
        let cuantos = wl::le32(&lista, 0).unwrap_or(0).min(511) as usize;
        let codigo = self.codigo();
        let mut bandas: Vec<CapacidadesBanda> = Vec::new();
        for i in 0..cuantos {
            let Some(c) = wl::le32(&lista, 4 + 4 * i) else { break };
            let c = c as u16;
            // Solo los de 20 MHz: de ellos sale la lista de canales.
            let Some(mhz) = wl::mhz_de_chanspec(codigo, c) else { continue };
            if wl::chanspec(codigo, mhz) != Some(c) {
                continue;
            }
            let Some(banda) = Banda::de_mhz(mhz) else { continue };
            let i = match bandas.iter().position(|b| b.banda == banda) {
                Some(i) => i,
                None => {
                    let tasas = if banda == Banda::G2 { 0xFFF } else { 0xFF0 };
                    bandas.push(CapacidadesBanda { banda, tasas, ..CapacidadesBanda::default() });
                    bandas.len() - 1
                }
            };
            if let Some(b) = bandas.get_mut(i)
                && !b.canales.iter().any(|x| x.mhz == mhz)
            {
                b.canales.push(CanalChip { mhz, potencia_max: 20, limites: 0 });
            }
        }
        if bandas.is_empty() {
            return Err(Fallo::protocolo(format!("el firmware no dio ningún canal ({cuantos} códigos)")));
        }
        bandas.sort_by_key(|b| b.banda);
        for b in &mut bandas {
            b.canales.sort_by_key(|c| c.mhz);
        }
        let antenas = match self.var_u32("rxchain") {
            Ok(a) if a != 0 => a as u8,
            _ => 1,
        };
        let estaciones = self.var_u32("maxassoc").map(|n| n.clamp(1, 128) as u16).unwrap_or(8);
        let mut descarga = 0;
        if self.fw.suplicante {
            descarga |= descarga::CUATRO_VIAS;
        }
        if self.fw.sae {
            descarga |= descarga::SAE;
        }
        let mut sabe = sabe::PUNTO_ACCESO | sabe::GESTION_PROTEGIDA;
        if self.fw.sae_externa {
            sabe |= sabe::SAE_EXTERNA;
        }
        self.capacidades = Capacidades {
            reparto: Reparto::Firmware,
            descarga,
            sabe,
            bandas,
            cifrados: vec![Cifrado::Wep40, Cifrado::Wep104, Cifrado::Tkip, Cifrado::Ccmp128, Cifrado::BipCmac128],
            combinaciones: vec![
                Combinacion { estaciones: 1, puntos: 0, total: 1, canales: 1 },
                Combinacion { estaciones: 0, puntos: 1, total: 1, canales: 1 },
            ],
            antenas_tx: antenas,
            antenas_rx: antenas,
            nombres_por_busqueda: 10,
            mtu_maximo: 1500,
            max_estaciones: estaciones,
            ..Capacidades::default()
        };
        Ok(())
    }

    fn codigo(&self) -> Codigo {
        if self.fw.codigo_ac { Codigo::Ac } else { Codigo::N }
    }

    /// Tras una caída o una reanudación que perdió el chip.
    fn recargar(&mut self) -> Result<(), Fallo> {
        self.t.reiniciar(&mut self.diario)?;
        self.olvidar();
        self.encendida = false;
        self.preparar()
    }

    fn olvidar(&mut self) {
        self.conexion = None;
        self.busqueda = None;
        self.sae = None;
        self.ap_activo = false;
        self.interfaz = None;
    }

    // --- Lo que llega --------------------------------------------------------------------------

    fn entregar(&mut self, recogido: Recogido, n: &mut Novedades) {
        for nota in recogido.notas {
            self.diario.avisar(nota);
        }
        for trama in recogido.avisos {
            if let Some(aviso) = eventos::leer(&trama) {
                self.avisado(&aviso, n);
            }
        }
        for trama in recogido.tramas {
            let Some(interfaz) = self.interfaz.map(|i| i.0) else { continue };
            self.contadores.rx_tramas = self.contadores.rx_tramas.wrapping_add(1);
            self.contadores.rx_bytes = self.contadores.rx_bytes.wrapping_add(trama.len() as u64);
            n.tramas.push(Trama {
                datos: trama,
                formato: Formato::Ethernet,
                interfaz: Some(interfaz),
                marcas: recibida::DESCIFRADA | recibida::SIN_CABECERA | recibida::SIN_FINAL | recibida::ORDENADA,
                mhz: self.conexion.as_ref().map_or(0, |c| c.mhz),
                ..Trama::default()
            });
        }
        for (marca, bien) in recogido.enviadas {
            if !bien {
                self.contadores.tx_errores = self.contadores.tx_errores.wrapping_add(1);
            }
            if marca != 0 {
                n.enviadas.push(Enviada { marca, acusada: bien, intentos: 1, tramas: 1, acusadas: u16::from(bien), ..Enviada::default() });
            }
        }
        if recogido.hay_lugar {
            n.hay_lugar = 0x0F;
        }
        if let Some(porque) = recogido.caido {
            self.caida(porque);
        }
        n.eventos.append(&mut self.eventos);
    }

    fn caida(&mut self, porque: String) {
        self.diario.avisar(format!("el firmware se cayó: {porque}"));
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

    fn avisado(&mut self, a: &Aviso<'_>, n: &mut Novedades) {
        let Some((interfaz, modo)) = self.interfaz else { return };
        match a.codigo {
            eventos::RESULTADO_BUSQUEDA => self.resultado_de_busqueda(a, n),
            eventos::ERROR_MIC => {
                self.eventos.push(Evento::FalloMichael { interfaz, mac: a.mac, grupo: a.marcas & eventos::DE_GRUPO != 0 });
            }
            eventos::PIDE_SAE => self.pide_sae(interfaz, a),
            eventos::TRAMA_SAE => self.trama_sae(interfaz, a, n),
            _ if modo == Modo::PuntoAcceso => self.aviso_de_punto(interfaz, a),
            _ => self.aviso_de_estacion(interfaz, a),
        }
    }

    fn aviso_de_punto(&mut self, interfaz: u8, a: &Aviso<'_>) {
        match a.codigo {
            eventos::ASOCIA | eventos::REASOCIA if a.estado == eventos::BIEN => {
                self.eventos.push(Evento::EstacionEntra { interfaz, mac: a.mac, elementos: a.datos.to_vec() });
            }
            eventos::DISOCIA | eventos::DESAUTENTICA | eventos::DESAUTENTICADO => {
                self.eventos.push(Evento::EstacionSale { interfaz, mac: a.mac, motivo: a.motivo as u16 });
            }
            _ => {}
        }
    }

    fn aviso_de_estacion(&mut self, interfaz: u8, a: &Aviso<'_>) {
        let Some(c) = self.conexion.as_mut() else { return };
        let baja = matches!(a.codigo, eventos::DESAUTENTICADO | eventos::DESAUTENTICA | eventos::DISOCIA)
            || (a.codigo == eventos::ENLACE && a.marcas & eventos::SUBIO == 0);
        if c.conectada {
            if baja && a.mac == c.bssid {
                let del_punto = matches!(a.codigo, eventos::DESAUTENTICA | eventos::DISOCIA);
                self.conexion = None;
                self.t.soltar_destinos();
                self.eventos.push(Evento::Desconectada { interfaz, motivo: a.motivo as u16, del_punto, elementos: Vec::new() });
            }
            return;
        }
        let mut fallo = None;
        match a.codigo {
            eventos::SET_SSID if a.estado == eventos::BIEN => {
                c.unida = true;
                c.bssid = a.mac;
            }
            eventos::SET_SSID => fallo = Some(format!("asociarse: estado {} motivo {}", a.estado, a.motivo)),
            eventos::SUPLICANTE if a.estado == eventos::SUPLICANTE_LISTO => c.saludo_hecho = true,
            eventos::SUPLICANTE => fallo = Some(format!("saludo de claves: estado {} motivo {}", a.estado, a.motivo)),
            _ if baja => fallo = Some(format!("el punto cortó (aviso {}, motivo {})", a.codigo, a.motivo)),
            _ => {}
        }
        if let Some(texto) = fallo {
            self.fallar_conexion(&texto);
            return;
        }
        let lista = self.conexion.as_ref().is_some_and(|c| c.unida && (!c.saluda || c.saludo_hecho));
        if lista {
            self.conectada(interfaz);
        }
    }

    /// `conectar` terminó mal: se deja al chip quieto y se avisa.
    fn fallar_conexion(&mut self, porque: &str) {
        let Some(c) = self.conexion.take() else { return };
        self.diario.avisar(porque.to_string());
        let r = self.poner(wl::DISOCIAR, &wl::valor_y_mac(3, c.bssid));
        self.intentar(r);
        self.t.soltar_destinos();
        self.eventos.push(Evento::Conectada {
            interfaz: c.interfaz,
            estado: 1,
            bssid: c.bssid,
            mhz: c.mhz,
            pedidos: Vec::new(),
            respuesta: Vec::new(),
            autorizada: false,
            itinerancia: false,
        });
    }

    /// Recoge del chip lo que se acordó y avisa que la conexión está.
    fn conectada(&mut self, interfaz: u8) {
        let codigo = self.codigo();
        let mhz = self.var_u32("chanspec").ok().and_then(|c| wl::mhz_de_chanspec(codigo, c as u16));
        let bssid = self.leer(wl::BSSID, 6).ok().and_then(|b| Mac::try_from(b.get(..6)?).ok());
        let largos = self.var_leer("assoc_info", &[], 32).unwrap_or_default();
        let pide = wl::le32(&largos, 0).unwrap_or(0).min(2048) as usize;
        let contesta = wl::le32(&largos, 4).unwrap_or(0).min(2048) as usize;
        let elementos = |yo: &mut Fmac, nombre: &str, n: usize| -> Vec<u8> {
            if n == 0 {
                return Vec::new();
            }
            let mut r = yo.var_leer(nombre, &[], 2048).unwrap_or_default();
            r.truncate(n);
            r
        };
        let pedidos = elementos(self, "assoc_req_ies", pide);
        let respuesta = elementos(self, "assoc_resp_ies", contesta);
        let Some(c) = self.conexion.as_mut() else { return };
        c.conectada = true;
        c.mhz = mhz.unwrap_or(c.mhz);
        c.bssid = bssid.unwrap_or(c.bssid);
        self.eventos.push(Evento::Conectada {
            interfaz,
            estado: 0,
            bssid: c.bssid,
            mhz: c.mhz,
            pedidos,
            respuesta,
            autorizada: c.saluda,
            itinerancia: false,
        });
    }

    fn resultado_de_busqueda(&mut self, a: &Aviso<'_>, n: &mut Novedades) {
        let Some((interfaz, sync, _)) = self.busqueda else { return };
        if a.estado != eventos::PARCIAL {
            self.busqueda = None;
            self.eventos.push(Evento::FinBusqueda { interfaz, cancelada: a.estado != eventos::BIEN });
            return;
        }
        // buflen, version, sync_id, bss_count y la red.
        if wl::le16(a.datos, 8) != Some(sync) || wl::le16(a.datos, 10) != Some(1) {
            return;
        }
        let Some(red) = a.datos.get(12..).and_then(|d| wl::red(self.codigo(), d)) else { return };
        n.tramas.push(Trama {
            datos: wl::como_trama(&red, self.mac),
            formato: Formato::Dot11,
            interfaz: Some(interfaz),
            mhz: red.mhz,
            senal: red.senal,
            ruido: red.ruido,
            marcas: recibida::EN_BUSQUEDA,
            ..Trama::default()
        });
    }

    fn pide_sae(&mut self, interfaz: u8, a: &Aviso<'_>) {
        let Some(bssid) = a.datos.get(2..8).and_then(|m| Mac::try_from(m).ok()) else { return };
        let largo = wl::le32(a.datos, 8).unwrap_or(0).min(32) as usize;
        let Some(ssid) = a.datos.get(12..12 + largo) else { return };
        self.sae = Some((bssid, ssid.to_vec()));
        if let Some(c) = self.conexion.as_mut() {
            c.bssid = bssid;
            c.plazo = ahora().saturating_add(PLAZO_CONEXION_NS);
        }
        self.eventos.push(Evento::PideAutenticar { interfaz, bssid, ssid: ssid.to_vec(), akm: Akm::Sae });
    }

    /// Una trama de autenticación que el firmware recibió para el equipo: 16
    /// bytes suyos y la trama 802.11.
    fn trama_sae(&mut self, interfaz: u8, a: &Aviso<'_>, n: &mut Novedades) {
        let Some(cuerpo) = a.datos.get(16 + 24..) else { return };
        let chanspec = a.datos.get(2..4).map(|c| u16::from_be_bytes([c[0], c[1]]));
        let mhz = chanspec.and_then(|c| wl::mhz_de_chanspec(self.codigo(), c)).unwrap_or(0);
        let bssid = self.sae.as_ref().map_or(a.mac, |s| s.0);
        let mut t = vec![0xB0, 0, 0, 0];
        t.extend_from_slice(&self.mac);
        t.extend_from_slice(&a.mac);
        t.extend_from_slice(&bssid);
        t.extend_from_slice(&[0, 0]);
        t.extend_from_slice(cuerpo);
        n.tramas.push(Trama { datos: t, formato: Formato::Dot11, interfaz: Some(interfaz), mhz, ..Trama::default() });
    }

    /// Manda por el firmware una trama de autenticación de SAE.
    fn enviar_autenticacion(&mut self, trama: &[u8]) -> Result<(), ErrorTx> {
        if !self.fw.sae_externa || trama.first() != Some(&0xB0) {
            return Err(ErrorTx::NoSoportado);
        }
        let (Some(da), Some(bssid), Some(cuerpo)) = (trama.get(4..10), trama.get(16..22), trama.get(24..)) else {
            return Err(ErrorTx::Medida);
        };
        if cuerpo.len() > 1500 {
            return Err(ErrorTx::Medida);
        }
        let canal = self.conexion.as_ref().and_then(|c| numero_de(c.mhz)).unwrap_or(0);
        let paquete = self.paquete_gestion;
        self.paquete_gestion = self.paquete_gestion.wrapping_add(1);
        let mut d = vec![0u8; 32];
        d[4..8].copy_from_slice(&4000u32.to_le_bytes());
        d[8..10].copy_from_slice(&(cuerpo.len() as u16).to_le_bytes());
        d[10..12].copy_from_slice(&[trama[0], 0]);
        d[12..14].copy_from_slice(&u16::from(canal).to_le_bytes());
        d[14..20].copy_from_slice(da);
        d[20..26].copy_from_slice(bssid);
        d[28..32].copy_from_slice(&paquete.to_le_bytes());
        d.extend_from_slice(cuerpo);
        self.var_poner("mgmt_frame", &d).map_err(|f| {
            self.diario.avisar(f.texto);
            ErrorTx::NoSoportado
        })
    }

    // --- Conectar y ser punto ------------------------------------------------------------------

    fn bits_de(cifrado: Option<Cifrado>) -> Result<u32, Fallo> {
        match cifrado {
            None => Ok(0),
            Some(Cifrado::Wep40 | Cifrado::Wep104) => Ok(wl::CON_WEP),
            Some(Cifrado::Tkip) => Ok(wl::CON_TKIP),
            Some(Cifrado::Ccmp128) => Ok(wl::CON_AES),
            Some(otro) => Err(Fallo::no_soportado(&format!("el cifrado {otro:?} en este firmware"))),
        }
    }

    fn wpa_auth(akm: Akm) -> Result<u32, Fallo> {
        Ok(match akm {
            Akm::WpaPsk => wl::WPA_PSK,
            Akm::WpaDot1x => wl::WPA_1X,
            Akm::Psk => wl::WPA2_PSK,
            Akm::Dot1x => wl::WPA2_1X,
            Akm::PskSha256 => wl::WPA2_PSK_SHA256,
            Akm::Dot1xSha256 => wl::WPA2_1X_SHA256,
            Akm::FtPsk => wl::WPA2_PSK | wl::WPA2_FT,
            Akm::FtDot1x => wl::WPA2_1X | wl::WPA2_FT,
            Akm::Sae => wl::WPA3_SAE,
            otro => return Err(Fallo::no_soportado(&format!("el método {otro:?} en este firmware"))),
        })
    }

    /// Deja en el firmware la seguridad de la red. Devuelve si él hará el saludo.
    fn poner_seguridad(&mut self, s: &Seguridad, pmk: &[u8], contrasena: &[u8]) -> Result<bool, Fallo> {
        let wsec = Self::bits_de(s.pareja)? | Self::bits_de(s.grupo)?;
        self.var_poner_u32("wsec", wsec)?;
        let auth = match s.akm {
            Some(akm) => Self::wpa_auth(akm)?,
            None => 0,
        };
        self.var_poner_u32("wpa_auth", auth)?;
        let mfp = match (s.gestion_exigida, s.gestion_protegida) {
            (true, _) => 2,
            (false, true) => 1,
            _ => 0,
        };
        let r = self.var_poner_u32("mfp", mfp);
        if mfp == 2 {
            r?;
        } else {
            self.intentar(r);
        }
        let sae = s.akm.is_some_and(Akm::es_sae);
        let saluda = self.fw.suplicante
            && ((s.akm.is_some() && !pmk.is_empty() && !sae) || (sae && (self.fw.sae || self.fw.sae_externa)));
        if self.fw.suplicante {
            self.var_poner_u32("sup_wpa", u32::from(saluda))?;
        }
        if sae && self.fw.sae {
            if contrasena.is_empty() {
                return Err(Fallo::no_soportado("SAE sin la contraseña"));
            }
            if self.wcc {
                self.poner(wl::PMK, &wl::pmk(contrasena, wl::CONTRASENA))?;
            } else {
                self.var_poner("sae_password", &wl::contrasena_sae(contrasena))?;
            }
        } else if sae && !self.fw.sae_externa {
            return Err(Fallo::no_soportado("WPA3 (SAE): este firmware no lo hace ni deja hacerlo al equipo"));
        } else if saluda && !sae {
            self.poner(wl::PMK, &wl::pmk(pmk, 0))?;
        }
        Ok(saluda)
    }

    fn unir(&mut self, que: &Conectar) -> Result<bool, Fallo> {
        self.poner_u32(wl::INFRA, 1)?;
        let ie = elemento_de_seguridad(&que.elementos, que.seguridad.wpa1).unwrap_or(&[]).to_vec();
        self.var_poner("wpaie", &ie)?;
        let auth = if que.seguridad.akm.is_some_and(Akm::es_sae) { 3 } else { u32::from(que.clave_compartida) };
        self.var_poner_u32("auth", auth)?;
        let mut seguridad = que.seguridad;
        if let Some((indice, clave)) = &que.wep {
            let cifrado = if clave.len() == 5 { Cifrado::Wep40 } else { Cifrado::Wep104 };
            let c = Clave {
                interfaz: que.interfaz,
                estacion: None,
                enlace: 0,
                cifrado,
                indice: *indice,
                clave: clave.clone(),
                rsc: 0,
                para_enviar: true,
            };
            let (d, _) = wl::clave(&c, None, false).ok_or_else(|| Fallo::no_soportado("esa clave WEP"))?;
            self.var_poner("wsec_key", &d)?;
            seguridad.pareja = Some(cifrado);
            seguridad.grupo = Some(cifrado);
        }
        let saluda = self.poner_seguridad(&seguridad, &que.pmk, &que.contrasena)?;
        let bssid = if que.bssid == [0; 6] { [0xFF; 6] } else { que.bssid };
        let canal = (que.mhz != 0).then(|| wl::chanspec(self.codigo(), que.mhz)).flatten();
        if self.var_poner("join", &wl::unirse(&que.ssid, bssid, canal)).is_err() {
            // Los firmware sin `join` se unen con la orden de siempre.
            self.poner(wl::PONER_SSID, &wl::ssid_con_bssid(&que.ssid, bssid, canal))?;
        }
        Ok(saluda)
    }

    fn levantar_punto(&mut self, que: &PuntoFirmware) -> Result<(), Fallo> {
        let chanspec = wl::chanspec(self.codigo(), que.canal.primario)
            .ok_or_else(|| Fallo::no_soportado(&format!("el canal de {} MHz", que.canal.primario)))?;
        self.poner_u32(wl::BAJAR, 1)?;
        let r = self.var_poner_u32("apsta", 0);
        self.intentar(r);
        self.poner_u32(wl::INFRA, 1)?;
        self.poner_u32(wl::PUNTO_ACCESO, 1)?;
        if que.baliza.intervalo != 0 {
            self.poner_u32(wl::INTERVALO_BALIZA, u32::from(que.baliza.intervalo))?;
        }
        if que.baliza.dtim != 0 {
            self.poner_u32(wl::DTIM, u32::from(que.baliza.dtim))?;
        }
        self.var_poner_u32("chanspec", u32::from(chanspec))?;
        self.poner_u32(wl::SUBIR, 1)?;
        self.var_poner_u32("auth", 0)?;
        let ie = elemento_de_seguridad(&que.baliza.cola, que.seguridad.wpa1).unwrap_or(&[]).to_vec();
        if !ie.is_empty() {
            self.var_poner("wpaie", &ie)?;
        }
        let s = &que.seguridad;
        let wsec = Self::bits_de(s.pareja)? | Self::bits_de(s.grupo)?;
        self.var_poner_u32("wsec", wsec)?;
        let auth = match s.akm {
            Some(akm) => Self::wpa_auth(akm)?,
            None => 0,
        };
        self.var_poner_u32("wpa_auth", auth)?;
        match s.akm {
            None => {}
            Some(akm) if akm.es_sae() => {
                if !self.fw.sae {
                    return Err(Fallo::no_soportado("un punto de acceso WPA3 con este firmware"));
                }
                if self.wcc {
                    self.poner(wl::PMK, &wl::pmk(&que.contrasena, wl::CONTRASENA))?;
                } else {
                    self.var_poner("sae_password", &wl::contrasena_sae(&que.contrasena))?;
                }
            }
            Some(_) => self.poner(wl::PMK, &wl::pmk(&que.pmk, 0))?,
        }
        self.poner(wl::PONER_SSID, &wl::ssid_con_bssid(&que.ssid, [0; 6], None))?;
        let r = self.var_poner_u32("closednet", u32::from(que.oculto));
        self.intentar(r);
        Ok(())
    }

    fn bajar_punto(&mut self) -> Result<(), Fallo> {
        let r = self.poner(wl::PONER_SSID, &[0u8; 48]);
        self.intentar(r);
        self.poner_u32(wl::BAJAR, 1)?;
        self.poner_u32(wl::PUNTO_ACCESO, 0)?;
        self.poner_u32(wl::SUBIR, 1)?;
        self.ap_activo = false;
        self.t.soltar_destinos();
        Ok(())
    }

    fn lista(&self) -> Result<(), Fallo> {
        if self.suspendida {
            Err(Fallo::nuevo(controlador::Causa::Suspendido, "el chip está suspendido"))
        } else if !self.encendida {
            Err(Fallo::nuevo(controlador::Causa::Argumento, "la radio está apagada"))
        } else {
            Ok(())
        }
    }

    fn actual(&self, interfaz: u8) -> Result<Modo, Fallo> {
        self.interfaz
            .filter(|i| i.0 == interfaz)
            .map(|i| i.1)
            .ok_or_else(|| Fallo::nuevo(controlador::Causa::Argumento, format!("la interfaz {interfaz} no está puesta")))
    }
}

impl Comun for Fmac {
    fn describir(&self) -> String {
        let mut s = format!(
            "{}\nfirmware: {}\ncanales {}, búsqueda v{}, saludo en el chip {}, SAE {}\n",
            self.t.describir(),
            self.fw.version,
            if self.fw.codigo_ac { "ac" } else { "n" },
            self.fw.busqueda,
            if self.fw.suplicante { "sí" } else { "no" },
            if self.fw.sae { "en el chip" } else if self.fw.sae_externa { "en el equipo" } else { "no" },
        );
        s.push_str(&format!(
            "recibidas {} ({} bytes), enviadas {} ({} bytes, {} fallidas), caídas {}\n",
            self.contadores.rx_tramas,
            self.contadores.rx_bytes,
            self.contadores.tx_tramas,
            self.contadores.tx_bytes,
            self.contadores.tx_errores,
            self.caidas,
        ));
        s
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.t.ausente()
    }

    fn suspender(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        if let Some(c) = self.conexion.take() {
            let r = self.poner(wl::DISOCIAR, &wl::valor_y_mac(3, c.bssid));
            self.intentar(r);
            self.eventos.push(Evento::Desconectada { interfaz: c.interfaz, motivo: 3, del_punto: false, elementos: Vec::new() });
            notas.push("se cortó la conexión".to_string());
        }
        if let Some((interfaz, _, _)) = self.busqueda.take() {
            self.eventos.push(Evento::FinBusqueda { interfaz, cancelada: true });
        }
        self.t.soltar_destinos();
        notas.append(&mut self.t.suspender());
        self.suspendida = true;
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        let perdido = self.t.reanudar(&mut self.diario)?;
        self.suspendida = false;
        let mut notas = Vec::new();
        if perdido {
            let (encendida, interfaz) = (self.encendida, self.interfaz);
            self.olvidar();
            self.encendida = false;
            self.preparar()?;
            notas.push("el chip perdió su firmware y se volvió a cargar".to_string());
            if encendida {
                self.encender()?;
            }
            if let Some((id, modo)) = interfaz {
                self.poner_interfaz(&Interfaz { id, modo, mac: self.mac, multienlace: false })?;
            }
        }
        Ok(Reanudacion { retomado: perdido, perdidas: 0, notas })
    }
}

impl ControladorWifi for Fmac {
    fn chip(&self) -> String {
        format!("Broadcom/Cypress FullMAC ({})", self.fw.version)
    }

    fn mac(&self) -> Mac {
        self.mac
    }

    fn capacidades(&self) -> Capacidades {
        self.capacidades.clone()
    }

    fn encender(&mut self) -> Result<(), Fallo> {
        if self.encendida {
            return Ok(());
        }
        self.poner_u32(wl::SUBIR, 1)?;
        self.poner_u32(wl::INFRA, 1)?;
        self.encendida = true;
        Ok(())
    }

    fn apagar(&mut self) -> Result<(), Fallo> {
        if !self.encendida {
            return Ok(());
        }
        self.busqueda = None;
        self.conexion = None;
        self.interfaz = None;
        self.t.soltar_destinos();
        self.poner_u32(wl::BAJAR, 1)?;
        self.encendida = false;
        Ok(())
    }

    fn atender(&mut self, numero: u32, paquete: &Paquete) -> Novedades {
        let mut n = Novedades::default();
        if self.suspendida {
            return n;
        }
        let mut recogido = Recogido::default();
        self.t.atender(numero, paquete.datos[0], &mut recogido);
        self.entregar(recogido, &mut n);
        n
    }

    fn revisar(&mut self) -> Novedades {
        let mut n = Novedades::default();
        if self.suspendida {
            return n;
        }
        let mut recogido = Recogido::default();
        self.t.revisar(&mut recogido);
        self.entregar(recogido, &mut n);
        let t = ahora();
        if let Some((interfaz, _, plazo)) = self.busqueda
            && t > plazo
        {
            self.busqueda = None;
            self.diario.avisar("la búsqueda no terminó a tiempo");
            self.eventos.push(Evento::FinBusqueda { interfaz, cancelada: true });
        }
        if self.conexion.as_ref().is_some_and(|c| !c.conectada && t > c.plazo) {
            self.fallar_conexion("la conexión no terminó a tiempo");
        }
        n.eventos.append(&mut self.eventos);
        n
    }

    fn transmitir(&mut self, envio: &Envio<'_>) -> Result<(), ErrorTx> {
        if self.suspendida {
            return Err(ErrorTx::Suspendido);
        }
        if self.interfaz.is_none_or(|i| i.0 != envio.interfaz) {
            return Err(ErrorTx::Desconocida);
        }
        if envio.formato == Formato::Dot11 {
            return self.enviar_autenticacion(envio.datos);
        }
        if envio.datos.len() < 14 || envio.datos.len() > 1518 {
            return Err(ErrorTx::Medida);
        }
        let prioridad = envio.tid.unwrap_or(match envio.acceso {
            Acceso::Fondo => 1,
            Acceso::Normal => 0,
            Acceso::Video => 5,
            Acceso::Voz => 6,
        });
        self.t.transmitir(envio.datos, prioridad & 7, envio.marca)?;
        self.contadores.tx_tramas = self.contadores.tx_tramas.wrapping_add(1);
        self.contadores.tx_bytes = self.contadores.tx_bytes.wrapping_add(envio.datos.len() as u64);
        Ok(())
    }

    fn poner_interfaz(&mut self, interfaz: &Interfaz) -> Result<(), Fallo> {
        if self.interfaz.is_some_and(|i| i.0 != interfaz.id) {
            return Err(Fallo::no_soportado("más de una interfaz a la vez"));
        }
        if interfaz.modo == Modo::Monitor {
            return Err(Fallo::no_soportado("el modo monitor en FullMAC"));
        }
        if interfaz.mac != [0; 6] && interfaz.mac != self.mac {
            self.var_poner("cur_etheraddr", &interfaz.mac)?;
            self.mac = interfaz.mac;
        }
        self.t.modo_punto(interfaz.modo == Modo::PuntoAcceso);
        self.interfaz = Some((interfaz.id, interfaz.modo));
        Ok(())
    }

    fn quitar_interfaz(&mut self, id: u8) -> Result<(), Fallo> {
        let modo = self.actual(id)?;
        if modo == Modo::PuntoAcceso && self.ap_activo {
            self.bajar_punto()?;
        }
        self.conexion = None;
        self.busqueda = None;
        self.interfaz = None;
        self.t.soltar_destinos();
        Ok(())
    }

    fn buscar(&mut self, que: &Buscar) -> Result<(), Fallo> {
        self.lista()?;
        self.actual(que.interfaz)?;
        if self.busqueda.is_some() {
            return Err(Fallo::nuevo(controlador::Causa::Lleno, "ya hay una búsqueda en marcha"));
        }
        let codigo = self.codigo();
        let canales: Vec<u16> = que.canales.iter().filter_map(|c| wl::chanspec(codigo, c.0)).collect();
        if canales.is_empty() && !que.canales.is_empty() {
            return Err(Fallo::no_soportado("ninguno de los canales pedidos"));
        }
        self.sync = self.sync.wrapping_add(1);
        let d = wl::escan(
            self.fw.busqueda,
            self.sync,
            &wl::Busqueda {
                canales: &canales,
                nombres: &que.nombres,
                bssid: if que.bssid == [0; 6] { [0xFF; 6] } else { que.bssid },
                activa_ms: u32::from(que.activa_ms.max(10)),
                pasiva_ms: u32::from(que.pasiva_ms.max(20)),
            },
        );
        self.var_poner("escan", &d)?;
        self.busqueda = Some((que.interfaz, self.sync, ahora().saturating_add(PLAZO_BUSQUEDA_NS)));
        Ok(())
    }

    fn cancelar_busqueda(&mut self, interfaz: u8) -> Result<(), Fallo> {
        if self.busqueda.is_none_or(|b| b.0 != interfaz) {
            return Ok(());
        }
        // Una búsqueda de un solo canal imposible corta la que está en marcha.
        let d = wl::escan(
            self.fw.busqueda,
            0,
            &wl::Busqueda { canales: &[0xFFFF], nombres: &[], bssid: [0xFF; 6], activa_ms: u32::MAX, pasiva_ms: u32::MAX },
        );
        let parametros = d.get(8..).unwrap_or(&[]).to_vec();
        // El fin llega como aviso, con estado de cancelada.
        self.poner(50, &parametros)
    }

    fn conectar(&mut self, que: &Conectar) -> Result<(), Fallo> {
        self.lista()?;
        if self.actual(que.interfaz)? != Modo::Estacion {
            return Err(Fallo::nuevo(controlador::Causa::Argumento, "la interfaz no es de estación"));
        }
        if que.ssid.is_empty() || que.ssid.len() > 32 {
            return Err(Fallo::nuevo(controlador::Causa::Argumento, "nombre de red de largo imposible"));
        }
        self.conexion = None;
        self.sae = None;
        self.t.soltar_destinos();
        let saluda = self.unir(que).map_err(|f| f.en("conectar"))?;
        self.conexion = Some(Conexion {
            interfaz: que.interfaz,
            bssid: que.bssid,
            mhz: que.mhz,
            saluda,
            unida: false,
            saludo_hecho: false,
            conectada: false,
            plazo: ahora().saturating_add(PLAZO_CONEXION_NS),
        });
        Ok(())
    }

    fn desconectar(&mut self, interfaz: u8, motivo: u16) -> Result<(), Fallo> {
        self.actual(interfaz)?;
        let Some(c) = self.conexion.take() else { return Ok(()) };
        self.t.soltar_destinos();
        self.poner(wl::DISOCIAR, &wl::valor_y_mac(u32::from(motivo), c.bssid))
    }

    fn autorizar(&mut self, interfaz: u8, mac: Mac, si: bool) -> Result<(), Fallo> {
        if self.actual(interfaz)? != Modo::PuntoAcceso {
            return Ok(());
        }
        self.poner(if si { wl::AUTORIZAR } else { wl::DESAUTORIZAR }, &mac)
    }

    fn autenticada(&mut self, interfaz: u8, bssid: Mac, estado: u16, pmkid: Option<[u8; 16]>, pmk: &[u8]) -> Result<(), Fallo> {
        self.actual(interfaz)?;
        let Some((_, ssid)) = self.sae.take().filter(|s| s.0 == bssid) else {
            return Err(Fallo::nuevo(controlador::Causa::Argumento, "el firmware no pidió SAE con ese punto"));
        };
        if estado == 0 && !pmk.is_empty() && self.fw.suplicante {
            self.poner(wl::PMK, &wl::pmk(pmk, 0))?;
        }
        let mut d = vec![0u8; 60];
        d[..2].copy_from_slice(&(if estado == 0 { 4u16 } else { 3 }).to_le_bytes());
        d[2..8].copy_from_slice(&bssid);
        let largo = ssid.len().min(32);
        d[8..12].copy_from_slice(&(largo as u32).to_le_bytes());
        d[12..12 + largo].copy_from_slice(ssid.get(..largo).unwrap_or(&[]));
        if let Some(id) = pmkid {
            d[44..60].copy_from_slice(&id);
        }
        self.var_poner("auth_status", &d)
    }

    fn punto_firmware(&mut self, interfaz: u8, que: Option<&PuntoFirmware>) -> Result<(), Fallo> {
        self.lista()?;
        if self.actual(interfaz)? != Modo::PuntoAcceso {
            return Err(Fallo::nuevo(controlador::Causa::Argumento, "la interfaz no es de punto de acceso"));
        }
        let Some(que) = que else {
            return if self.ap_activo { self.bajar_punto() } else { Ok(()) };
        };
        if self.ap_activo {
            self.bajar_punto()?;
        }
        if let Err(f) = self.levantar_punto(que) {
            let r = self.bajar_punto();
            self.intentar(r);
            return Err(f.en("levantar el punto de acceso"));
        }
        self.ap_activo = true;
        Ok(())
    }

    fn expulsar(&mut self, interfaz: u8, mac: Mac, motivo: u16) -> Result<(), Fallo> {
        self.actual(interfaz)?;
        self.poner(wl::EXPULSAR, &wl::valor_y_mac(u32::from(motivo), mac))
    }

    fn poner_clave(&mut self, clave: &Clave) -> Result<UsoClave, Fallo> {
        let modo = self.actual(clave.interfaz)?;
        let como_punto = modo == Modo::PuntoAcceso;
        let peer = match (clave.estacion, como_punto) {
            (None, _) => None,
            (Some(_), false) => self.conexion.as_ref().map(|c| c.bssid),
            // El servicio numera las estaciones; en un punto de acceso del
            // firmware las claves de cada una las pone él.
            (Some(_), true) => return Err(Fallo::no_soportado("claves de una estación del punto de acceso")),
        };
        let wep = matches!(clave.cifrado, Cifrado::Wep40 | Cifrado::Wep104);
        let (d, bits) = wl::clave(clave, peer.filter(|_| !wep), como_punto)
            .ok_or_else(|| Fallo::no_soportado(&format!("el cifrado {:?} en este firmware", clave.cifrado)))?;
        self.var_poner("wsec_key", &d)?;
        if peer.is_none() || wep {
            let wsec = self.var_u32("wsec")?;
            self.var_poner_u32("wsec", wsec | bits)?;
        }
        Ok(UsoClave::default())
    }

    fn quitar_clave(&mut self, interfaz: u8, _estacion: Option<u16>, _enlace: u8, indice: u8) -> Result<(), Fallo> {
        self.actual(interfaz)?;
        let mut d = vec![0u8; 164];
        d[..4].copy_from_slice(&u32::from(indice).to_le_bytes());
        d[116..120].copy_from_slice(&2u32.to_le_bytes());
        self.var_poner("wsec_key", &d)
    }

    fn ahorro(&mut self, interfaz: u8, como: &Ahorro) -> Result<(), Fallo> {
        self.actual(interfaz)?;
        self.poner_u32(wl::AHORRO, if como.activo { 2 } else { 0 })?;
        if como.activo {
            let r = self.var_poner_u32("pm2_sleep_ret", u32::from(como.espera_ms.clamp(10, 2000)));
            self.intentar(r);
        }
        Ok(())
    }

    fn fijar_potencia(&mut self, _interfaz: u8, dbm: i8) -> Result<(), Fallo> {
        // En cuartos de dBm; el bit alto dice que manda sobre la tabla.
        let cuartos = u32::from(dbm.clamp(0, 31) as u8) * 4;
        self.var_poner_u32("qtxpower", cuartos.min(127) | 1 << 31)
    }

    fn fijar_region(&mut self, region: &Region) -> Result<(), Fallo> {
        if region.pais == *b"00" {
            return Ok(());
        }
        let mut d = [0u8; 12];
        d[..2].copy_from_slice(&region.pais);
        d[4..8].copy_from_slice(&(-1i32).to_le_bytes());
        d[8..10].copy_from_slice(&region.pais);
        self.var_poner("country", &d)?;
        self.medir_capacidades()
    }

    fn medidas(&mut self, _estacion: u16) -> Option<MedidasEstacion> {
        if !self.conexion.as_ref().is_some_and(|c| c.conectada) {
            return None;
        }
        let rssi = self.leer(wl::RSSI, 12).ok().and_then(|r| wl::le32(&r, 0))? as i32;
        // En unidades de 500 kbit/s.
        let tasa = self.leer(12, 4).ok().and_then(|r| wl::le32(&r, 0)).filter(|&r| r != 0 && r < 10_000);
        Some(MedidasEstacion {
            senal: rssi.clamp(-128, 0) as i8,
            tasa_tx: tasa.map(|r| Tasa::Legado { x100k: (r * 5) as u16, preambulo_corto: false }),
            ..MedidasEstacion::default()
        })
    }

    fn contadores(&self) -> Contadores {
        self.contadores.clone()
    }
}
