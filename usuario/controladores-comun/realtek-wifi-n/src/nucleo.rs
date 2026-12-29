//! El controlador: identifica el chip, lo pone en marcha y hace lo que pide el
//! servicio de la familia `wifi`. Es el mismo para los tres transportes.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::espera::pausa_us;
use controlador::fallo::{Causa, Fallo};
use controlador::familias::wifi::*;
use controlador::familias::{Comun, Reanudacion};
use controlador::firmware::Firmware;
use controlador::modulo::Diario;

use crate::bus::{Bus, Cola, Recibido, TipoBus, esperar, m8, m16, m32};
use crate::chip::{self, Chip, Variante};
use crate::claves::{self, Claves};
use crate::efuse::{self, LARGO};
use crate::h2c::H2c;
use crate::potencia::Potencias;
use crate::regs as r;
use crate::tablas::{self, Placa};
use crate::{calibracion, encendido, firmware, mac, rf, rx, tx};

/// Lo que el módulo le da al controlador.
pub struct Opciones {
    pub firmware: Firmware,
    pub diario: Diario,
    /// Nombre comercial de la placa, si el módulo lo sabe por su identificador.
    pub modelo: &'static str,
}

const ANTENAS: [u8; 4] = [0, 1, 3, 7];
/// Conexiones seguidas sin una sola respuesta tras las que ya no se reinicia el chip.
const REINTENTOS_MUDO: u8 = 3;
/// Fallos seguidos de órdenes al firmware tras los que se lo da por colgado.
const COLGADO: u8 = 4;

struct Peer {
    id: u16,
    mac: Mac,
    macid: u8,
    estado: EstadoEstacion,
    /// Tasas que admite: 12 heredadas y los MCS de dos flujos.
    tasas: u32,
    ht: bool,
    ancho40: bool,
    gi_corto: bool,
    densidad: u8,
    factor: u8,
    /// Señal media en dBm, multiplicada por 8; 0 si no llegó nada.
    senal: i32,
    nivel: u8,
    tasa_tx: Option<Tasa>,
    tasa_rx: Option<Tasa>,
    reintentos: u64,
    fallidas: u64,
    visto: u64,
    /// TID con envío agregado en marcha, un bit por cada uno.
    agregando: u16,
    /// De gestión: las que se le mandaron y las que llegaron de ella para esta
    /// dirección. Dicen de qué lado se cortó una conexión que no se completó.
    gestion_tx: u32,
    gestion_rx: u32,
    /// Todo lo que se le oyó, balizas incluidas.
    oidas: u32,
    /// Lo que dijo el chip de las que se le mandaron: acusadas, sin acuse y reintentos.
    acuses: [u32; 3],
}

struct Puesta {
    interfaz: u8,
    estacion: Option<u16>,
    indice: u8,
    cifrado: Cifrado,
    lugar: u8,
}

#[derive(Default)]
struct Bluetooth {
    info: u8,
    reparto: u8,
}

pub struct Realtek<B: Bus> {
    bus: B,
    v: Variante,
    placa: Placa,
    modelo: &'static str,
    diario: Diario,
    mapa: Box<[u8; LARGO]>,
    direccion: Mac,
    nombre_firmware: String,
    codigo: Vec<u8>,
    version_firmware: (u16, u8),
    potencias: Potencias,
    h2c: H2c,
    claves: Claves,
    puestas: Vec<Puesta>,
    encendida: bool,
    /// Se apagó el chip desde que el bus lo reinició: antes de encenderlo, se reinicia.
    apagado: bool,
    /// Otro sistema lo había dejado andando.
    venia_encendido: bool,
    /// La última calibración IQ dio una medida que aplicar.
    iq_medida: bool,
    /// Tramas de gestión para esta dirección desde que se encendió, de cualquiera.
    para_mi: u32,
    /// Conexiones seguidas en que se oyó al punto y no contestó nada.
    mudos: u8,
    /// Hay que reiniciar el chip en la próxima revisión.
    revivir: bool,
    interfaz: Option<Interfaz>,
    monitor: Option<u8>,
    canal: Option<(u8, Canal)>,
    enlace: Option<Enlace>,
    peers: Vec<Peer>,
    baliza: Option<Baliza>,
    tim: [u8; 32],
    filtro: Filtro,
    recorriendo: bool,
    cck_alto: bool,
    bluetooth: Bluetooth,
    contadores: Contadores,
    ampdu: u32,
    reloj: u64,
    fallos_h2c: u8,
    lleno: bool,
}

/// Lee del chip qué es exactamente.
fn identificar(bus: &dyn Bus, chip: Chip) -> Result<Variante, Fallo> {
    let cfg = bus.leer32(r::SYS_CFG);
    if let Some(f) = bus.tomar_error() {
        return Err(f.en("identificar el chip"));
    }
    if cfg == 0xffff_ffff || cfg == 0 {
        return Err(Fallo::nuevo(Causa::Ausente, format!("el chip no contesta (SYS_CFG {:#010x})", cfg)));
    }
    if cfg & r::SYS_CFG_TRP_VAUX_EN != 0 {
        return Err(Fallo::no_soportado("los chips de prueba de fábrica"));
    }
    let corte = ((cfg & r::SYS_CFG_CHIP_VERSION_MASK) >> 12) as u8;
    let mut v = Variante {
        chip,
        bus: bus.tipo(),
        corte,
        umc: matches!(chip, Chip::R8192C | Chip::R8188E | Chip::R8723A) && cfg & r::SYS_CFG_VENDOR_ID != 0,
        tx: 1,
        rx: 1,
        radios: 1,
        alta_potencia: false,
        bluetooth: false,
    };
    match chip {
        Chip::R8192C if cfg & r::SYS_CFG_TYPE_ID != 0 => {
            let union = bus.leer32(r::HPON_FSM) & r::HPON_FSM_BONDING_MASK;
            v.tx = if union == r::HPON_FSM_BONDING_1T2R { 1 } else { 2 };
            v.rx = 2;
            v.radios = 2;
        }
        Chip::R8188E if corte == 8 => return Err(Fallo::no_soportado("el 8188E de corte I")),
        Chip::R8192E => {
            let union = bus.leer32(r::HPON_FSM) & r::HPON_FSM_BONDING_MASK;
            v.tx = if union == r::HPON_FSM_BONDING_1T2R { 1 } else { 2 };
            v.rx = 2;
            v.radios = 2;
        }
        Chip::R8723A | Chip::R8723B => {
            v.bluetooth = bus.leer32(r::MULTI_FUNC_CTRL) & r::MULTI_BT_FUNC_EN != 0;
        }
        _ => {}
    }
    Ok(v)
}

fn canal_de(mhz: u16) -> Option<u8> {
    match mhz {
        2484 => Some(14),
        2412..=2472 if (mhz - 2407) % 5 == 0 => Some(((mhz - 2407) / 5) as u8),
        _ => None,
    }
}

fn mhz_de(canal: u8) -> u16 {
    if canal == 14 { 2484 } else { 2407 + 5 * u16::from(canal) }
}

fn cifra_de(c: Cifrado) -> tx::Cifra {
    match c {
        Cifrado::Wep40 | Cifrado::Wep104 | Cifrado::Tkip => tx::Cifra::Rc4,
        _ => tx::Cifra::Ccmp,
    }
}

/// CWmin o CWmax como exponente.
fn exponente(cw: u16) -> u32 {
    16 - cw.leading_zeros()
}

impl<B: Bus> Realtek<B> {
    /// Identifica el chip, lee su memoria de fábrica y carga el firmware.
    pub fn nuevo(mut bus: B, chip: Chip, mut o: Opciones) -> Result<Realtek<B>, Fallo> {
        bus.preparar_mac()?;
        let mut v = identificar(&bus, chip)?;
        let mapa = efuse::leer(&bus)?;
        if !efuse::firmado(&mapa) {
            return Err(Fallo::protocolo("la memoria de fábrica (eFuse) no tiene la firma de Realtek"));
        }
        let donde = efuse::donde_mac(chip, v.bus);
        let mut direccion = [0u8; 6];
        let Some(bytes) = mapa.get(donde..donde + 6) else {
            return Err(Fallo::protocolo("la memoria de fábrica no llega hasta la dirección"));
        };
        direccion.copy_from_slice(bytes);
        if direccion[0] & 1 != 0 || direccion == [0; 6] {
            return Err(Fallo::protocolo("la memoria de fábrica no trae una dirección válida"));
        }
        // La versión de alta potencia del 8188CU.
        v.alta_potencia = v.chip == Chip::R8192C && v.bus == TipoBus::Usb && v.tx == 1 && mapa[0x79] & 0x20 != 0;

        let (nombre, datos) = o.firmware.primero(v.firmware())?;
        let (codigo, version) = firmware::separar(nombre, &datos)?;
        let codigo = codigo.to_vec();
        o.diario.anotar(format!(
            "{} corte {}, {}T{}R{}, firmware {} versión {}.{}",
            chip.nombre(),
            v.corte,
            v.tx,
            v.rx,
            if v.bluetooth { ", con Bluetooth" } else { "" },
            nombre,
            version.0,
            version.1
        ));
        let potencias = Potencias::del_efuse(chip, &mapa);
        let placa = Placa { tipo: 0, corte: v.corte, paquete: 0, bus_usb: v.bus == TipoBus::Usb };
        Ok(Realtek {
            potencias,
            placa,
            modelo: o.modelo,
            diario: o.diario,
            mapa,
            direccion,
            nombre_firmware: nombre.to_string(),
            codigo,
            version_firmware: version,
            h2c: H2c::nuevo(chip),
            claves: Claves::nueva(chip::claves(chip)),
            puestas: Vec::new(),
            encendida: false,
            apagado: false,
            venia_encendido: false,
            iq_medida: false,
            para_mi: 0,
            mudos: 0,
            revivir: false,
            interfaz: None,
            monitor: None,
            canal: None,
            enlace: None,
            peers: Vec::new(),
            baliza: None,
            tim: [0; 32],
            filtro: Filtro::default(),
            recorriendo: false,
            cck_alto: false,
            bluetooth: Bluetooth::default(),
            contadores: Contadores::default(),
            ampdu: 0,
            reloj: 0,
            fallos_h2c: 0,
            lleno: false,
            v,
            bus,
        })
    }

    fn cristal(&self) -> Option<u8> {
        let en = |i: usize| self.mapa.get(i).copied().filter(|&b| b != 0xff).map(|b| b & 0x3f);
        match self.v.chip {
            Chip::R8188E | Chip::R8188F | Chip::R8192E | Chip::R8723B => en(0xb9),
            Chip::R8723A if self.mapa[0x30] >= 1 && self.mapa[0x30] != 0xff => en(0x33),
            _ => None,
        }
    }

    fn apagar_chip(&mut self) {
        encendido::apagar(&self.bus, &self.v);
        self.apagado = true;
    }

    fn arrancar_chip(&mut self) -> Result<(), Fallo> {
        if self.v.bus == TipoBus::Usb && mac::alimentado(&self.bus, self.v.chip) {
            self.diario.anotar("el chip venía encendido de antes: se apaga y se empieza de cero");
            self.venia_encendido = true;
            self.apagar_chip();
            mac::comprobar(&self.bus, "apagar el chip que venía encendido")?;
        }
        if self.apagado {
            // Los que además son Bluetooth no: el reinicio cortaría también al otro.
            if !matches!(self.v.chip, Chip::R8723A | Chip::R8723B) {
                if let Err(f) = self.bus.renacer() {
                    let f = f.en("reiniciar el aparato tras apagar su chip");
                    if self.bus.ausente() {
                        return Err(f);
                    }
                    self.diario.avisar(format!("{}; se enciende sin ese reinicio", f));
                }
            }
            self.apagado = false;
        }
        encendido::encender(&self.bus, &self.v)?;
        mac::paginas_y_colas(&self.bus, &self.v);
        mac::comprobar(&self.bus, "repartir la memoria de tramas")?;

        firmware::cargar(&self.bus, self.v.chip, &self.codigo)?;
        self.h2c.reiniciar();

        mac::antena(&self.bus, &self.v);
        let t = tablas::tablas(&self.v);
        rf::cargar_mac(&self.bus, t.mac, &self.placa);
        mac::tras_la_tabla(&self.bus, self.v.chip);
        let cristal = self.cristal();
        rf::iniciar_bb(&self.bus, &self.v, &self.placa, cristal)?;
        rf::iniciar_radio(&self.bus, &self.v, &self.placa)?;
        mac::tras_la_radio(&self.bus, &self.v);
        mac::limites(&self.bus, &self.v)?;
        encendido::arreglos_usb(&self.bus, &self.v);
        mac::ajustes(&self.bus, &self.v);
        mac::propios_sdio(&self.bus, &self.v);
        if self.v.bus == TipoBus::Pci {
            self.bus.anunciar_anillos();
            mac::enlace_pci(&self.bus, &self.v);
        }
        self.claves.vaciar(&self.bus);
        claves::activar_motor(&self.bus);
        self.poner_potencia(1, false);
        mac::finales(&self.bus, &self.v);
        calibracion::calibrar_lc(&self.bus, &self.v);
        self.iq_medida = calibracion::calibrar_iq(&self.bus, &self.v, &mut self.h2c)?;
        if !self.iq_medida {
            self.diario.anotar("la calibración IQ no dio una medida estable: quedan los valores de las tablas");
        }
        self.medidor_de_temperatura();
        self.cck_alto = mac::tras_calibrar(&self.bus, &self.v);
        encendido::encender_radio(&self.bus, &self.v, &mut self.h2c)?;
        self.bus.escribir16(r::RXFLTMAP2, 0xffff);
        self.bus.escribir16(r::RXFLTMAP0, 0xffff);
        m32(&self.bus, r::OFDM0_XA_AGC_CORE1, r::OFDM0_X_AGC_CORE1_IGI_MASK, 0x1e);
        mac::comprobar(&self.bus, "terminar de encender")?;
        self.bus.arrancar()
    }

    fn medidor_de_temperatura(&self) {
        let (reg, valor) = match self.v.chip {
            Chip::R8188F => {
                let v = rf::leer(&self.bus, rf::Camino::A, r::RF6052_REG_T_METER_8723B as u8);
                (r::RF6052_REG_T_METER_8723B, v | 0x30000)
            }
            Chip::R8192E | Chip::R8723B => (r::RF6052_REG_T_METER_8723B, 0x37cf8),
            Chip::R8192C | Chip::R8723A => (r::RF6052_REG_T_METER, 0x60),
            Chip::R8188E => (r::RF6052_REG_T_METER_8723B, 0x37cf8),
        };
        rf::escribir(&self.bus, self.v.chip, rf::Camino::A, reg as u8, valor);
    }

    fn poner_potencia(&self, canal: u8, ancho40: bool) {
        self.potencias.poner(&self.bus, self.v.chip, canal, ancho40, self.v.tx, self.v.alta_potencia);
    }

    /// Lo que decide si lo enviado sale bien al aire, para el diario.
    fn estado_de_la_radio(&self) -> String {
        let b = &self.bus;
        format!(
            "radio {:#07x}, IQ {} {:#010x}, potencia {:#010x} y {:#010x}, banda base {:#010x}, {:#010x}, {:#010x}, {:#010x} y {:#010x}, cristal {:#010x}",
            rf::leer(b, rf::Camino::A, r::RF6052_REG_MODE_AG as u8),
            if self.iq_medida { "medida" } else { "sin medida" },
            b.leer32(r::OFDM0_XA_TX_IQ_IMBALANCE),
            b.leer32(r::TX_AGC_A_CCK1_MCS32),
            b.leer32(r::TX_AGC_B_CCK11_A_CCK2_11),
            b.leer32(r::FPGA0_RF_MODE),
            b.leer32(r::FPGA0_XA_RF_INT_OE),
            b.leer32(r::FPGA0_XAB_RF_SW_CTRL),
            b.leer32(r::OFDM0_TRX_PATH_ENABLE),
            b.leer32(r::OFDM0_XA_AGC_CORE1),
            b.leer32(r::AFE_XTAL_CTRL)
        )
    }

    fn detener(&mut self) {
        if !self.encendida {
            return;
        }
        self.bus.escribir8(r::TXPAUSE, 0xff);
        self.bus.escribir16(r::RXFLTMAP0, 0);
        self.bus.escribir16(r::RXFLTMAP2, 0);
        encendido::apagar_radio(&self.bus, &self.v);
        self.bus.parar();
        self.apagar_chip();
        self.encendida = false;
        self.olvidar();
        let _ = self.bus.tomar_error();
    }

    /// Lo puesto por el servicio se pierde al apagar.
    fn olvidar(&mut self) {
        self.puestas.clear();
        self.interfaz = None;
        self.monitor = None;
        self.canal = None;
        self.enlace = None;
        self.peers.clear();
        self.baliza = None;
        self.tim = [0; 32];
        self.filtro = Filtro::default();
        self.recorriendo = false;
        self.bluetooth = Bluetooth::default();
        self.fallos_h2c = 0;
        self.lleno = false;
        self.para_mi = 0;
        self.revivir = false;
    }

    fn exigir_encendida(&self) -> Result<(), Fallo> {
        if self.encendida {
            Ok(())
        } else {
            Err(Fallo::protocolo("la radio está apagada"))
        }
    }

    fn orden(&mut self, datos: &[u8]) {
        match self.h2c.enviar(&self.bus, datos) {
            Ok(()) => self.fallos_h2c = 0,
            Err(f) => {
                self.fallos_h2c = self.fallos_h2c.saturating_add(1);
                self.diario.avisar(format!("orden {:#04x} al firmware: {}", datos.first().copied().unwrap_or(0), f));
            }
        }
    }

    fn es_punto(&self) -> bool {
        self.interfaz.as_ref().is_some_and(|i| i.modo == Modo::PuntoAcceso)
    }

    fn filtro_de_recepcion(&self) {
        let mut rcr = mac::filtro_base();
        let asociada = !self.es_punto() && self.enlace.as_ref().is_some_and(|e| e.asociado);
        if asociada && !self.recorriendo && !self.filtro.otras_balizas && self.monitor.is_none() {
            rcr |= r::RCR_CHECK_BSSID_MATCH | r::RCR_CHECK_BSSID_BEACON;
        }
        if self.es_punto() {
            // Los `PS-Poll` de las estaciones dormidas.
            rcr |= r::RCR_ACCEPT_PM;
        }
        let todo = self.monitor.is_some();
        if todo || self.filtro.ajenas {
            rcr |= r::RCR_ACCEPT_AP;
        }
        if todo || self.filtro.control {
            rcr |= r::RCR_ACCEPT_CTRL_FRAME;
        }
        if todo {
            rcr |= r::RCR_ACCEPT_DATA_FRAME | r::RCR_ACCEPT_PM;
        }
        if self.filtro.fcs_mal {
            rcr |= r::RCR_ACCEPT_CRC32;
        }
        self.bus.escribir32(r::RCR, rcr);
        self.bus.escribir16(r::RXFLTMAP1, if todo || self.filtro.control { 0xffff } else { 0x0400 });
    }

    fn tipo_de_red(&self, tipo: u32) {
        m8(&self.bus, r::MSR, 0x03, tipo);
    }

    fn escribir_direccion(&self, registro: u16, mac: &Mac) {
        for (i, &b) in (0u16..).zip(mac.iter()) {
            self.bus.escribir8(registro + i, b);
        }
    }

    fn informar_conexion(&mut self, macid: u8, rol: u8, si: bool) {
        if self.v.chip.h2c_nuevo() {
            let parm = u8::from(si) | (rol << 4);
            self.orden(&[r::H2C_8723B_MEDIA_STATUS_RPT as u8, parm, macid, 0]);
        } else {
            self.orden(&[r::H2C_JOIN_BSS_REPORT as u8, u8::from(si)]);
        }
    }

    fn ancho_en_uso_40(&self) -> bool {
        self.canal.as_ref().is_some_and(|(_, c)| c.ancho == Ancho::M40)
    }

    /// Le dice al firmware qué tasas usar con una estación, según su señal.
    fn mascara_de_tasas(&mut self, k: usize, forzar: bool) {
        // El 8188E elige las tasas en el equipo.
        if self.v.chip == Chip::R8188E {
            return;
        }
        let ancho40 = self.ancho_en_uso_40();
        let dos = self.v.tx == 2 && self.v.rx == 2;
        let Some(p) = self.peers.get_mut(k) else { return };
        let snr = (p.senal / 8).clamp(-100, 0) + 100;
        let (mut alto, mut bajo) = (50, 20);
        match p.nivel {
            1 => alto += 5,
            2 => {
                alto += 5;
                bajo += 5;
            }
            _ => {}
        }
        let nivel = if p.senal == 0 || snr > alto {
            0
        } else if snr > bajo {
            1
        } else {
            2
        };
        if nivel == p.nivel && !forzar {
            return;
        }
        p.nivel = nivel;
        let cck = p.tasas & 0x000f != 0;
        let ofdm = p.tasas & 0x0ff0 != 0;
        let mut m = p.tasas;
        let ratr = if p.ht {
            let (alta, media, baja_ancha, baja) = if dos {
                (0x0f8f_0000, 0x0f8f_f000, 0x0f8f_f015, 0x0f8f_f005)
            } else {
                (0x000f_0000, 0x000f_f000, 0x000f_f015, 0x000f_f005)
            };
            m &= match nivel {
                0 => alta,
                1 => media,
                _ if ancho40 => baja_ancha,
                _ => baja,
            };
            if !cck {
                if dos { r::RATEID_IDX_GN_N2SS } else { r::RATEID_IDX_GN_N1SS }
            } else if ancho40 {
                if dos { r::RATEID_IDX_BGN_40M_2SS } else { r::RATEID_IDX_BGN_40M_1SS }
            } else if dos {
                r::RATEID_IDX_BGN_20M_2SS_BN
            } else {
                r::RATEID_IDX_BGN_20M_1SS_BN
            }
        } else if cck && ofdm {
            m &= match nivel {
                0 => 0x0f00,
                1 => 0x0ff0,
                _ => 0x0ff5,
            };
            r::RATEID_IDX_BG
        } else if ofdm {
            m &= if nivel == 0 { 0x0f00 } else { 0x0ff0 };
            r::RATEID_IDX_G
        } else {
            m &= if m & 0x000c != 0 { 0x000d } else { 0x000f };
            r::RATEID_IDX_B
        };
        // Si el recorte dejó la máscara vacía, valen todas las que admite.
        if m == 0 {
            m = p.tasas;
        }
        let sgi = p.gi_corto;
        let macid = p.macid;
        if self.v.chip.h2c_nuevo() {
            let b = m.to_le_bytes();
            let ancho = u8::from(ancho40 && p.ancho40);
            let dato = ratr as u8 | if sgi { 0x80 } else { 0 };
            self.orden(&[r::H2C_8723B_MACID_CFG_RAID as u8, macid, dato, ancho, b[0], b[1], b[2], b[3]]);
        } else {
            let alta = ((m >> 16) as u16).to_le_bytes();
            let baja = (m as u16).to_le_bytes();
            let arg = 0x80 | if sgi { 0x20 } else { 0 };
            self.orden(&[r::H2C_SET_RATE_MASK as u8, alta[0], alta[1], arg, baja[0], baja[1]]);
        }
    }

    fn informar_senal(&mut self, k: usize) {
        if self.v.chip == Chip::R8188E {
            return;
        }
        let Some(p) = self.peers.get(k) else { return };
        if p.senal == 0 {
            return;
        }
        let snr = ((p.senal / 8).clamp(-100, 0) + 100) as u8;
        let macid = p.macid;
        if self.v.chip.h2c_nuevo() {
            let datos = [r::H2C_8723B_RSSI_SETTING as u8, macid, 0, snr, 0, 0, 0, 0];
            let largo = if self.v.chip == Chip::R8723B { 4 } else { 8 };
            self.orden(&datos[..largo]);
        } else {
            self.orden(&[r::H2C_SET_RSSI as u8, macid, 0, snr]);
        }
    }

    /// El reparto del aire con el Bluetooth según lo que esté haciendo.
    fn convivir(&mut self) {
        if self.v.chip != Chip::R8723B || !self.v.bluetooth {
            return;
        }
        let i = u32::from(self.bluetooth.info);
        let hay = |b: u32| i & b != 0;
        let conectado = hay(r::BT_INFO_8723B_1ANT_B_CONNECTION);
        let sco = conectado && hay(r::BT_INFO_8723B_1ANT_B_SCO_ESCO);
        let a2dp = conectado && hay(r::BT_INFO_8723B_1ANT_B_A2DP);
        let hid = conectado && hay(r::BT_INFO_8723B_1ANT_B_HID);
        let pan = conectado && hay(r::BT_INFO_8723B_1ANT_B_FTP);
        let ocupado = conectado && (i & 0x1f) != r::BT_INFO_8723B_1ANT_B_CONNECTION
            && hay(r::BT_INFO_8723B_1ANT_B_SCO_ESCO | r::BT_INFO_8723B_1ANT_B_SCO_BUSY | r::BT_INFO_8723B_1ANT_B_ACL_BUSY);
        let asociada = self.enlace.as_ref().is_some_and(|e| e.asociado);
        const LIBRE: [u8; 5] = [0x08, 0, 0, 0, 0];
        let (turnos, reparto) = if !asociada {
            (LIBRE, 0)
        } else if hay(r::BT_INFO_8723B_1ANT_B_INQ_PAGE) {
            if sco || hid || a2dp {
                ([0x61, 0x35, 0x03, 0x11, 0x11], 4)
            } else if pan {
                ([0x61, 0x3f, 0x03, 0x11, 0x11], 4)
            } else {
                (LIBRE, 7)
            }
        } else if !ocupado {
            let v = self.bus.leer32(0x0770);
            (LIBRE, if (v & 0xffff) + (v >> 16) <= 60 { 2 } else { 7 })
        } else if hid && !a2dp && !sco && !pan {
            ([0x61, 0x20, 0x03, 0x11, 0x11], 5)
        } else if a2dp && !hid && !sco && !pan {
            ([0x61, 0x35, 0x03, 0x11, 0x11], 4)
        } else if a2dp && pan {
            ([0x51, 0x21, 0x03, 0x10, 0x10], 4)
        } else if a2dp && hid {
            ([0x51, 0x21, 0x03, 0x10, 0x10], 3)
        } else {
            ([0x61, 0x35, 0x03, 0x11, 0x11], 4)
        };
        let [a, b, c, d, e] = turnos;
        self.orden(&[r::H2C_8723B_B_TYPE_TDMA as u8, a, b, c, d, e]);
        let (uno, dos): (u32, u32) = match reparto {
            0 => (0x5555_5555, 0x5555_5555),
            2 => (0x5a5a_5a5a, 0x5a5a_5a5a),
            3 => (0x5555_5555, 0x5a5a_5a5a),
            4 => (0x5a5a_5a5a, 0xaaaa_5a5a),
            5 => (0x5a5a_5a5a, 0xaa5a_5a5a),
            _ => (0xaaaa_aaaa, 0xaaaa_aaaa),
        };
        self.bus.escribir32(r::BT_COEX_TABLE1, uno);
        self.bus.escribir32(r::BT_COEX_TABLE2, dos);
        self.bus.escribir32(r::BT_COEX_TABLE3, 0x00ff_ffff);
        self.bus.escribir8(r::BT_COEX_TABLE4, 0x03);
        self.bluetooth.reparto = reparto;
    }

    // --- Balizas ---------------------------------------------------------------

    fn elemento_tim(&self) -> Vec<u8> {
        // El bit 0 de la estación 0 son las tramas de grupo y va aparte.
        let grupo = self.tim[0] & 1;
        let mut mapa = self.tim;
        mapa[0] &= !1;
        let primero = mapa.iter().position(|&b| b != 0).unwrap_or(0) & !1;
        let ultimo = mapa.iter().rposition(|&b| b != 0).unwrap_or(0).max(primero);
        let trozo = mapa.get(primero..=ultimo).unwrap_or(&[0]);
        // La cuenta del DTIM no cambia: cada baliza es DTIM.
        let mut e = alloc::vec![5u8, (3 + trozo.len()) as u8, 0, 1, primero as u8 | grupo];
        e.extend_from_slice(trozo);
        e
    }

    fn descargar_baliza(&mut self) -> Result<(), Fallo> {
        let Some(b) = &self.baliza else { return Ok(()) };
        let mut trama = b.cabeza.clone();
        trama.extend_from_slice(&self.elemento_tim());
        trama.extend_from_slice(&b.cola);
        let largo = u16::try_from(trama.len()).map_err(|_| Fallo::protocolo("la baliza es demasiado larga"))?;
        let pedido = tx::Pedido {
            cola: Cola::Baliza,
            macid: 0,
            grupo: true,
            gestion: true,
            datos: false,
            qos: false,
            secuencia: 0,
            cifra: tx::Cifra::Ninguna,
            clave_de_grupo: None,
            tasa: Some(0),
            reintentos: None,
            rts: false,
            cts_propio: false,
            agregar: false,
            densidad: 0,
            preambulo_corto: false,
            gi_corto: false,
            ancho40: None,
            informe: false,
        };
        let (desc, n) = tx::descriptor(self.v.chip, &pedido, largo);
        // Se limpia la marca de baliza recibida y se elige la del puerto 0.
        let valida = (r::BIT_BCN_VALID >> 16) as u8;
        m8(&self.bus, r::TDECTRL + 2, 0, u32::from(valida));
        m8(&self.bus, r::DWBCN1_CTRL_8723B + 2, r::BIT_SW_BCN_SEL >> 16, 0);
        self.bus
            .enviar(Cola::Baliza, desc.get(..n).unwrap_or(&[]), &trama)
            .map_err(|e| Fallo::protocolo(format!("no se pudo entregar la baliza: {:?}", e)))?;
        esperar("el chip no guardó la baliza en su memoria", 200, 20, || self.bus.leer8(r::TDECTRL + 2) & valida != 0)
    }

    fn balizar(&self, si: bool) {
        let reg = r::FWHW_TXQ_CTRL + 2;
        if si {
            m8(&self.bus, reg, 0, r::EN_BCNQ_DL >> 16);
            self.bus.escribir8(r::TBTT_PROHIBIT + 1, 0x80);
            m8(&self.bus, r::TBTT_PROHIBIT + 2, 0x0f, 0);
        } else {
            m8(&self.bus, reg, 1 << 6, 0);
            self.bus.escribir8(r::TBTT_PROHIBIT + 1, 0x64);
            m8(&self.bus, r::TBTT_PROHIBIT + 2, 1, 0);
        }
    }

    // --- Recepción -------------------------------------------------------------

    fn recoger(&mut self, recibidos: Vec<Recibido>, n: &mut Novedades) {
        let v = self.v;
        let cck_alto = self.cck_alto;
        let mhz = self.canal.as_ref().map_or(0, |(_, c)| c.primario);
        let fcs_mal = self.filtro.fcs_mal || self.monitor.is_some();
        for bloque in &recibidos {
            let mut mandatos: Vec<Vec<u8>> = Vec::new();
            let mut informes: Vec<(Vec<u8>, u64)> = Vec::new();
            let mut acuses: Vec<rx::Acuse> = Vec::new();
            let mut errores = 0u64;
            let mut ampdu = self.ampdu;
            let tramas = &mut n.tramas;
            let entero = rx::partir(&v, bloque, |parte| match parte {
                rx::Parte::Mandato(d) => mandatos.push(d.to_vec()),
                rx::Parte::Acuse(a) => acuses.push(a),
                rx::Parte::Informe(d, validos) => informes.push((d.to_vec(), validos)),
                rx::Parte::Trama { c, fisica, datos } => {
                    if c.crc || c.icv {
                        errores += 1;
                        if !fcs_mal {
                            return;
                        }
                    }
                    let (senal, sgi) = if fisica.is_empty() { (0, false) } else { rx::medidas(&v, cck_alto, fisica, c.tasa) };
                    let mut marcas = 0;
                    if !c.sin_descifrar && c.seguridad != 0 {
                        marcas |= recibida::DESCIFRADA;
                    }
                    if c.crc {
                        marcas |= recibida::FCS_MAL;
                    }
                    if c.agregada {
                        marcas |= recibida::EN_AMPDU;
                        if c.primera {
                            ampdu = ampdu.wrapping_add(1);
                        }
                    }
                    tramas.push(Trama {
                        datos: datos.to_vec(),
                        mhz,
                        senal,
                        tasa: tx::tasa(c.tasa, c.ancho40, sgi, false),
                        marcas,
                        tsf: u64::from(c.tsf),
                        ampdu: if c.agregada { ampdu } else { 0 },
                        ..Trama::default()
                    });
                }
            });
            self.ampdu = ampdu;
            self.contadores.rx_errores = self.contadores.rx_errores.saturating_add(errores + u64::from(!entero));
            for m in mandatos {
                self.mandato(&m);
            }
            for a in acuses {
                if let Some(p) = self.peers.iter_mut().find(|p| p.macid == a.macid) {
                    p.acuses[usize::from(!a.acusada)] += 1;
                    p.acuses[2] += u32::from(a.reintentos);
                }
            }
            for (d, validos) in informes {
                self.informe(&d, validos, n);
            }
        }
        let reloj = self.reloj;
        let interfaz = self.monitor.or(self.interfaz.as_ref().map(|i| i.id));
        let propia = self.interfaz.as_ref().map(|i| i.mac);
        for t in &mut n.tramas {
            t.interfaz = interfaz;
            self.contadores.rx_tramas = self.contadores.rx_tramas.wrapping_add(1);
            self.contadores.rx_bytes = self.contadores.rx_bytes.wrapping_add(t.datos.len() as u64);
            let Some(origen) = t.datos.get(10..16) else { continue };
            let para_mi = t.datos[0] >> 2 & 3 == 0 && propia.is_some_and(|m| t.datos[4..10] == m);
            if para_mi {
                self.para_mi = self.para_mi.saturating_add(1);
            }
            if let Some(p) = self.peers.iter_mut().find(|p| p.mac == origen) {
                p.visto = reloj;
                p.oidas = p.oidas.saturating_add(1);
                if para_mi {
                    p.gestion_rx = p.gestion_rx.saturating_add(1);
                }
                p.tasa_rx = t.tasa.or(p.tasa_rx);
                if t.senal != 0 {
                    let s = i32::from(t.senal) * 8;
                    p.senal = if p.senal == 0 { s } else { p.senal + (s - p.senal) / 8 };
                }
            }
        }
    }

    /// Los avisos del firmware.
    fn mandato(&mut self, d: &[u8]) {
        let Some(&id) = d.first() else { return };
        if u32::from(id) == r::C2H_8723B_BT_INFO {
            if let Some(&info) = d.get(3) {
                self.bluetooth.info = info;
                self.convivir();
            }
        } else if u32::from(id) == r::C2H_8723B_RA_REPORT {
            let (Some(&tasa), Some(&macid)) = (d.get(2), d.get(3)) else { return };
            let ancho40 = d.get(8) == Some(&1);
            if let Some(p) = self.peers.iter_mut().find(|p| p.macid == macid) {
                p.tasa_tx = tx::tasa(tasa & 0x7f, ancho40, tasa & 0x80 != 0, false);
            }
        }
    }

    /// El recuento periódico de envíos del 8188E: una entrada de 8 bytes por
    /// identificador de estación.
    fn informe(&mut self, d: &[u8], validos: u64, n: &mut Novedades) {
        for (macid, e) in (0u8..64).zip(d.chunks_exact(8)) {
            if validos & (1u64 << macid) == 0 {
                continue;
            }
            let sin = u64::from(u16::from_le_bytes([e[0], e[1]]));
            let con: u64 = e[2..6].iter().map(|&b| u64::from(b)).sum();
            let perdidas = u64::from(e[6]);
            let total = sin + con + perdidas;
            if total == 0 {
                continue;
            }
            let reintentos: u64 = (1u64..).zip(e[2..6].iter()).map(|(i, &b)| i * u64::from(b)).sum();
            self.contadores.tx_errores = self.contadores.tx_errores.saturating_add(perdidas);
            let Some(p) = self.peers.iter_mut().find(|p| p.macid == macid) else { continue };
            p.reintentos = p.reintentos.saturating_add(reintentos);
            p.fallidas = p.fallidas.saturating_add(perdidas);
            n.enviadas.push(Enviada {
                marca: 0,
                estacion: Some(p.id),
                acusada: total > perdidas,
                dormia: false,
                tasa: p.tasa_tx,
                intentos: (1 + reintentos / total).min(255) as u8,
                tramas: total.min(u64::from(u16::MAX)) as u16,
                acusadas: (total - perdidas).min(u64::from(u16::MAX)) as u16,
            });
        }
    }

    fn registro_edca(acceso: usize) -> (u16, u32) {
        match acceso {
            0 => (r::EDCA_BK_PARAM, r::ACM_HW_CTRL_BK),
            1 => (r::EDCA_BE_PARAM, r::ACM_HW_CTRL_BE),
            2 => (r::EDCA_VI_PARAM, r::ACM_HW_CTRL_VI),
            _ => (r::EDCA_VO_PARAM, r::ACM_HW_CTRL_VO),
        }
    }

    fn poner_edca(&self, e: &Enlace) {
        let ranura: u32 = if e.ranura_corta { 9 } else { 20 };
        self.bus.escribir8(r::SLOT, ranura as u8);
        let con_n = self.peers.iter().any(|p| p.ht);
        let sifs = if con_n { 16 } else { 10 };
        for (i, q) in e.edca.iter().enumerate() {
            let (registro, acm) = Self::registro_edca(i);
            let aifs = (u32::from(q.aifsn) * ranura + sifs).min(255);
            let v = aifs
                | (exponente(q.cw_min) << r::EDCA_PARAM_ECW_MIN_SHIFT)
                | (exponente(q.cw_max) << r::EDCA_PARAM_ECW_MAX_SHIFT)
                | (u32::from(q.txop) << r::EDCA_PARAM_TXOP_SHIFT);
            self.bus.escribir32(registro, v);
            m8(&self.bus, r::ACM_HW_CTRL, acm, if q.admision { acm } else { 0 });
        }
    }

    fn poner_tasas_basicas(&self, basicas: u16) {
        let basicas = u32::from(basicas) & r::RESPONSE_RATE_BITMAP_ALL;
        // Solo las tasas: el preámbulo del acuse y el subcanal viven en el mismo registro.
        let quita = r::RESPONSE_RATE_BITMAP_ALL & !r::RESPONSE_RATE_RRSR_INIT_2G;
        m32(&self.bus, r::RESPONSE_RATE_SET, quita, basicas);
        let mayor = 31u32.saturating_sub(basicas.leading_zeros());
        self.bus.escribir8(r::INIRTS_RATE_SEL, mayor as u8);
    }

    /// El intervalo de agregación que admite la estación a la que se manda.
    fn limites_de_agregacion(&self, factor: u8, densidad: u8) {
        let tope = (1u8 << (factor.min(3) + 2)).min(0x0f);
        for (i, mut v) in (0u16..).zip([0x41u8, 0xa8, 0x72, 0xb9]) {
            if (v & 0xf0) > (tope << 4) {
                v = (v & 0x0f) | (tope << 4);
            }
            if (v & 0x0f) > tope {
                v = (v & 0xf0) | tope;
            }
            self.bus.escribir8(r::AGGLEN_LMT + i, v);
        }
        m8(&self.bus, r::AMPDU_MIN_SPACE, 0x07, u32::from(densidad & 7));
    }

    fn macid_libre(&self) -> Option<u8> {
        // El 0 es el punto de acceso (como estación) o la difusión; el 1 queda
        // reservado.
        (2..chip::estaciones(self.v.chip)).find(|m| self.peers.iter().all(|p| p.macid != *m))
    }

    fn capacidades_ht(&self) -> [u8; 26] {
        let mut h = [0u8; 26];
        // GI corto en 20 y 40, ambos anchos, STBC de un flujo al recibir y sin
        // ahorro de antenas.
        let cap: u16 = (1 << 1) | (3 << 2) | (1 << 5) | (1 << 6) | (1 << 8);
        h[..2].copy_from_slice(&cap.to_le_bytes());
        // A-MPDU de 64 K con 16 µs entre tramas.
        h[2] = 3 | (7 << 2);
        h[3] = 0xff;
        if self.v.radios >= 2 {
            h[4] = 0xff;
        }
        h[7] = 0x01;
        h[15] = 0x01;
        h
    }
}

impl<B: Bus + Send> ControladorWifi for Realtek<B> {
    fn chip(&self) -> String {
        format!(
            "Realtek {}{} corte {} (firmware {}.{})",
            self.v.chip.nombre(),
            if self.modelo.is_empty() { String::new() } else { format!(" ({})", self.modelo) },
            self.v.corte,
            self.version_firmware.0,
            self.version_firmware.1
        )
    }

    fn mac(&self) -> Mac {
        self.direccion
    }

    fn capacidades(&self) -> Capacidades {
        let elige_tasas = self.v.chip != Chip::R8188E;
        let canales = (1..=14u8).map(|c| CanalChip { mhz: mhz_de(c), potencia_max: 20, limites: 0 }).collect();
        Capacidades {
            reparto: Reparto::Equipo,
            descarga: descarga::BALIZA | if elige_tasas { descarga::TASA } else { 0 },
            sabe: sabe::PUNTO_ACCESO | sabe::MONITOR | sabe::INYECTAR | sabe::GESTION_PROTEGIDA,
            bandas: alloc::vec![CapacidadesBanda {
                banda: Banda::G2,
                canales,
                tasas: 0x0fff,
                ht: Some(self.capacidades_ht()),
                ..CapacidadesBanda::default()
            }],
            cifrados: alloc::vec![Cifrado::Wep40, Cifrado::Wep104, Cifrado::Tkip, Cifrado::Ccmp128],
            combinaciones: alloc::vec![Combinacion { estaciones: 1, puntos: 1, total: 1, canales: 1 }],
            antenas_tx: ANTENAS[usize::from(self.v.tx.min(3))],
            antenas_rx: ANTENAS[usize::from(self.v.rx.min(3))],
            intentos_tasa: if elige_tasas { 0 } else { 1 },
            mtu_maximo: 2304,
            max_estaciones: u16::from(chip::estaciones(self.v.chip).saturating_sub(2)),
            ..Capacidades::default()
        }
    }

    fn encender(&mut self) -> Result<(), Fallo> {
        if self.encendida {
            return Ok(());
        }
        let resultado = self.arrancar_chip();
        match resultado {
            Ok(()) => {
                self.encendida = true;
                self.filtro_de_recepcion();
                Ok(())
            }
            Err(f) => {
                self.diario.avisar(format!("no se pudo encender: {}", f));
                self.apagar_chip();
                let _ = self.bus.tomar_error();
                Err(f)
            }
        }
    }

    fn apagar(&mut self) -> Result<(), Fallo> {
        self.detener();
        Ok(())
    }

    fn atender(&mut self, numero: u32, paquete: &Paquete) -> Novedades {
        let mut n = Novedades::default();
        if !self.encendida {
            return n;
        }
        self.contadores.interrupciones = self.contadores.interrupciones.wrapping_add(1);
        let mut recibidos = Vec::new();
        self.bus.atender(numero, paquete, &mut recibidos);
        self.recoger(recibidos, &mut n);
        if self.lleno && self.bus.hay_lugar() {
            self.lleno = false;
            n.hay_lugar = 0x0f;
        }
        n
    }

    fn revisar(&mut self) -> Novedades {
        let mut n = Novedades::default();
        if !self.encendida || self.bus.ausente() {
            return n;
        }
        self.reloj = self.reloj.wrapping_add(1);
        let mut recibidos = Vec::new();
        self.bus.revisar(&mut recibidos);
        self.recoger(recibidos, &mut n);
        if let Some(f) = self.bus.tomar_error() {
            self.diario.avisar(format!("el transporte falló: {}", f));
        }
        if self.reloj % 2 == 0 {
            for k in 0..self.peers.len() {
                if self.peers[k].estado >= EstadoEstacion::Asociada {
                    self.informar_senal(k);
                    self.mascara_de_tasas(k, false);
                }
            }
            self.convivir();
        }
        let colgado = self.fallos_h2c >= COLGADO;
        if (colgado || self.revivir) && !self.bus.ausente() {
            self.revivir = false;
            let motivo = String::from(if colgado { "el firmware dejó de recibir órdenes" } else { "se oye al punto y no contesta nada" });
            self.diario.avisar(format!("{}: se reinicia el chip", motivo));
            self.detener();
            match self.encender() {
                Ok(()) => n.eventos.push(Evento::Rearrancado { motivo }),
                Err(f) => self.diario.avisar(format!("el chip no volvió a arrancar: {}", f)),
            }
        }
        n
    }

    fn transmitir(&mut self, envio: &Envio<'_>) -> Result<(), ErrorTx> {
        if !self.encendida {
            return Err(ErrorTx::Suspendido);
        }
        if self.bus.ausente() {
            return Err(ErrorTx::Ausente);
        }
        if envio.formato != Formato::Dot11 {
            return Err(ErrorTx::NoSoportado);
        }
        let d = envio.datos;
        if d.len() < 10 {
            return Err(ErrorTx::Medida);
        }
        let largo = u16::try_from(d.len()).map_err(|_| ErrorTx::Medida)?;
        let tipo = (d[0] >> 2) & 3;
        let subtipo = d[0] >> 4;
        let grupo = d[4] & 1 != 0;
        let gestion = tipo == 0;
        let datos = tipo == 2;
        let qos = datos && subtipo & 0x8 != 0;
        let secuencia = d.get(22..24).map_or(0, |s| u16::from_le_bytes([s[0], s[1]]) >> 4);
        // El saludo de claves va a la tasa más baja para que llegue.
        let cabecera = 24 + if qos { 2 } else { 0 };
        let saludo = datos && d.get(cabecera..cabecera + 8).is_some_and(|l| l[0] == 0xaa && l[6..8] == [0x88, 0x8e]);

        let peer = envio.estacion.and_then(|id| self.peers.iter().position(|p| p.id == id));
        let peer = peer.and_then(|k| self.peers.get(k));
        let macid = peer.map_or(0, |p| p.macid);
        let ht = peer.is_some_and(|p| p.ht);
        let densidad = peer.map_or(0, |p| p.densidad);
        let gi_corto = peer.is_some_and(|p| p.gi_corto);
        let cola = if envio.tras_dtim {
            Cola::Alta
        } else if !datos {
            Cola::Gestion
        } else {
            match envio.acceso {
                Acceso::Fondo => Cola::Bk,
                Acceso::Normal => Cola::Be,
                Acceso::Video => Cola::Vi,
                Acceso::Voz => Cola::Vo,
            }
        };
        let (mut cifra, mut clave_de_grupo) = (tx::Cifra::Ninguna, None);
        if let Some((indice, de_pareja)) = envio.clave {
            let estacion = if de_pareja { envio.estacion } else { None };
            let puesta = self
                .puestas
                .iter()
                .find(|p| p.interfaz == envio.interfaz && p.estacion == estacion && p.indice == indice);
            let Some(p) = puesta else { return Err(ErrorTx::NoSoportado) };
            cifra = cifra_de(p.cifrado);
            if !de_pareja && self.es_punto() {
                clave_de_grupo = Some(p.lugar);
            }
        }
        let intento = envio.tasas.first();
        let basica = self.enlace.as_ref().map_or(1, |e| e.tasas_basicas);
        // La más baja de las obligatorias: 1 Mbit/s si no hay ninguna.
        let baja = if basica == 0 { 0 } else { basica.trailing_zeros().min(11) as u8 };
        let tasa = match intento {
            Some(i) => Some(tx::numero(i.tasa)),
            None if gestion || saludo || self.monitor.is_some() => Some(baja),
            None if self.v.chip == Chip::R8188E => Some(baja),
            None => None,
        };
        let reintentos = if envio.sin_acuse {
            Some(0)
        } else {
            match intento {
                Some(i) => Some(i.veces.max(1)),
                None => (gestion || saludo).then_some(6),
            }
        };
        let ancho40 = self.canal.as_ref().filter(|(_, c)| c.ancho == Ancho::M40 && ht).map(|(_, c)| c.centro > c.primario);
        let pedido = tx::Pedido {
            cola,
            macid,
            grupo,
            gestion,
            datos,
            qos,
            secuencia,
            cifra,
            clave_de_grupo,
            tasa,
            reintentos,
            rts: intento.is_some_and(|i| i.rts),
            cts_propio: intento.is_some_and(|i| i.cts) || (datos && self.enlace.as_ref().is_some_and(|e| e.proteger_erp)),
            agregar: envio.agregable && qos && ht,
            densidad,
            preambulo_corto: self.enlace.as_ref().is_some_and(|e| e.preambulo_corto),
            gi_corto,
            ancho40,
            // El 8188E dice de cada una si el otro lado la acusó.
            informe: self.v.chip == Chip::R8188E && gestion && !envio.sin_acuse && peer.is_some(),
        };
        if let Some(i) = intento {
            if let Some(k) = envio.estacion.and_then(|id| self.peers.iter().position(|p| p.id == id)) {
                if datos {
                    self.peers[k].tasa_tx = Some(i.tasa);
                }
            }
        }
        let (desc, palabras) = tx::descriptor(self.v.chip, &pedido, largo);
        let resultado = self.bus.enviar(cola, desc.get(..palabras).unwrap_or(&[]), d);
        match &resultado {
            Ok(()) => {
                self.contadores.tx_tramas = self.contadores.tx_tramas.wrapping_add(1);
                self.contadores.tx_bytes = self.contadores.tx_bytes.wrapping_add(d.len() as u64);
                if gestion && let Some(p) = envio.estacion.and_then(|id| self.peers.iter_mut().find(|p| p.id == id)) {
                    p.gestion_tx = p.gestion_tx.saturating_add(1);
                }
            }
            Err(ErrorTx::ColaLlena) => self.lleno = true,
            Err(_) => self.contadores.tx_errores = self.contadores.tx_errores.saturating_add(1),
        }
        resultado
    }

    fn poner_interfaz(&mut self, i: &Interfaz) -> Result<(), Fallo> {
        self.exigir_encendida()?;
        if i.modo == Modo::Monitor {
            self.monitor = Some(i.id);
            self.filtro_de_recepcion();
            return Ok(());
        }
        if self.interfaz.as_ref().is_some_and(|a| a.id != i.id) {
            return Err(Fallo::no_soportado("dos interfaces a la vez"));
        }
        self.escribir_direccion(r::MACID, &i.mac);
        if i.modo == Modo::PuntoAcceso {
            let base = r::BEACON_DISABLE_TSF_UPDATE | r::BEACON_CTRL_MBSSID;
            self.bus.escribir8(r::BEACON_CTRL, base as u8);
            self.bus.escribir8(r::ATIMWND, 0x0c);
            self.bus.escribir16(r::TSFTR_SYN_OFFSET, 0x7fff);
            self.bus.escribir8(r::DUAL_TSF_RST, r::DUAL_TSF_RESET_TSF0 as u8);
            let funcion = base | r::BEACON_FUNCTION_ENABLE | r::BEACON_CTRL_TX_BEACON_RPT;
            self.bus.escribir8(r::BEACON_CTRL, funcion as u8);
            m8(&self.bus, r::CCK_CHECK, r::BIT_BCN_PORT_SEL, 0);
            self.tipo_de_red(r::MSR_LINKTYPE_AP);
        } else {
            self.balizar(false);
            m8(&self.bus, r::BEACON_CTRL, 0, r::BEACON_ATIM | r::BEACON_FUNCTION_ENABLE | r::BEACON_DISABLE_TSF_UPDATE);
            self.tipo_de_red(r::MSR_LINKTYPE_STATION);
        }
        self.interfaz = Some(*i);
        self.filtro_de_recepcion();
        Ok(())
    }

    fn quitar_interfaz(&mut self, id: u8) -> Result<(), Fallo> {
        self.exigir_encendida()?;
        if self.monitor == Some(id) {
            self.monitor = None;
        }
        if self.interfaz.as_ref().is_some_and(|i| i.id == id) {
            self.balizar(false);
            self.tipo_de_red(r::MSR_LINKTYPE_NONE);
            self.interfaz = None;
            self.enlace = None;
            self.baliza = None;
            self.peers.clear();
            self.puestas.retain(|p| p.interfaz != id);
            self.claves.quitar_todas(&self.bus, |i, _| i == id);
        }
        self.filtro_de_recepcion();
        Ok(())
    }

    fn poner_contexto(&mut self, id: u8, canal: &Canal) -> Result<(), Fallo> {
        self.exigir_encendida()?;
        if canal.banda != Banda::G2 {
            return Err(Fallo::no_soportado("la banda de 5 GHz en este chip"));
        }
        let Some(numero) = canal_de(canal.primario) else {
            return Err(Fallo::protocolo(format!("no hay canal en {} MHz", canal.primario)));
        };
        let (arriba, ht) = match canal.ancho {
            Ancho::M20SinHt => (None, false),
            Ancho::M20 => (None, true),
            Ancho::M40 => (Some(canal.centro > canal.primario), true),
            _ => return Err(Fallo::no_soportado("anchos de más de 40 MHz en este chip")),
        };
        self.bus.escribir8(r::TXPAUSE, 0xff);
        let s = rf::Sintonia { canal: numero, arriba, ht };
        let hecho = rf::sintonizar(&self.bus, &self.v, &s);
        self.poner_potencia(numero, arriba.is_some());
        self.bus.escribir8(r::TXPAUSE, 0);
        hecho?;
        self.canal = Some((id, *canal));
        match self.bus.tomar_error() {
            Some(f) => Err(f.en("cambiar de canal")),
            None => Ok(()),
        }
    }

    fn quitar_contexto(&mut self, id: u8) -> Result<(), Fallo> {
        if self.canal.as_ref().is_some_and(|(i, _)| *i == id) {
            self.canal = None;
        }
        Ok(())
    }

    fn ligar_contexto(&mut self, _interfaz: u8, _enlace: u8, _contexto: Option<u8>) -> Result<(), Fallo> {
        // Hay un solo canal: toda interfaz está en él.
        Ok(())
    }

    fn recorriendo(&mut self, _interfaz: u8, si: bool) {
        if !self.encendida {
            return;
        }
        self.recorriendo = si;
        if si {
            m8(&self.bus, r::BEACON_CTRL, 0, r::BEACON_DISABLE_TSF_UPDATE);
        }
        self.filtro_de_recepcion();
    }

    fn configurar_enlace(&mut self, interfaz: u8, e: &Enlace, cambios: u32) -> Result<(), Fallo> {
        self.exigir_encendida()?;
        if self.interfaz.as_ref().is_none_or(|i| i.id != interfaz) {
            return Err(Fallo::protocolo("esa interfaz no está puesta"));
        }
        let punto = self.es_punto();
        let antes = self.enlace.as_ref().is_some_and(|a| a.asociado);
        self.enlace = Some(e.clone());
        if cambios & cambio::BSSID != 0 {
            self.escribir_direccion(r::BSSID, &e.bssid);
        }
        if cambios & cambio::BALIZA != 0 && e.intervalo != 0 {
            self.bus.escribir16(r::BCN_INTERVAL, e.intervalo);
        }
        if cambios & cambio::ERP != 0 {
            let corto = if e.preambulo_corto { r::RSR_ACK_SHORT_PREAMBLE } else { 0 };
            m32(&self.bus, r::RESPONSE_RATE_SET, r::RSR_ACK_SHORT_PREAMBLE, corto);
        }
        if cambios & cambio::TASAS != 0 {
            self.poner_tasas_basicas(e.tasas_basicas);
        }
        if cambios & (cambio::EDCA | cambio::ERP | cambio::HT) != 0 {
            self.poner_edca(e);
        }
        if punto {
            if cambios & (cambio::BSSID | cambio::BALIZA) != 0 {
                if e.intervalo != 0 {
                    self.bus.escribir16(r::BCN_INTERVAL, e.intervalo);
                }
                self.informar_conexion(0, 0, true);
            }
        } else if cambios & cambio::ASOCIADO != 0 {
            if e.asociado {
                self.bus.escribir8(r::BCN_MAX_ERR, 0xff);
                self.bus.escribir16(r::BCN_PSR_RPT, 0xc000 | e.aid);
                // Ya se puede seguir el reloj de la red.
                m8(&self.bus, r::BEACON_CTRL, r::BEACON_DISABLE_TSF_UPDATE, 0);
                if let Some(k) = self.peers.iter().position(|p| p.mac == e.bssid) {
                    self.mascara_de_tasas(k, true);
                }
                self.informar_conexion(0, r::H2C_MACID_ROLE_AP as u8, true);
            } else if antes {
                m8(&self.bus, r::BEACON_CTRL, 0, r::BEACON_DISABLE_TSF_UPDATE);
                self.informar_conexion(0, r::H2C_MACID_ROLE_AP as u8, false);
            }
            self.convivir();
        }
        self.filtro_de_recepcion();
        match self.bus.tomar_error() {
            Some(f) => Err(f.en("configurar el enlace")),
            None => Ok(()),
        }
    }

    fn estacion(&mut self, e: &Estacion, estado: EstadoEstacion) -> Result<(), Fallo> {
        self.exigir_encendida()?;
        let punto = self.es_punto();
        let k = match self.peers.iter().position(|p| p.id == e.id) {
            Some(k) => k,
            None => {
                let macid = if punto {
                    self.macid_libre().ok_or_else(|| Fallo::protocolo("no quedan lugares para estaciones"))?
                } else {
                    0
                };
                self.peers.push(Peer {
                    id: e.id,
                    mac: e.mac,
                    macid,
                    estado: EstadoEstacion::Nueva,
                    tasas: 0x000f,
                    ht: false,
                    ancho40: false,
                    gi_corto: false,
                    densidad: 0,
                    factor: 0,
                    senal: 0,
                    nivel: 0,
                    tasa_tx: None,
                    tasa_rx: None,
                    reintentos: 0,
                    fallidas: 0,
                    visto: self.reloj,
                    agregando: 0,
                    gestion_tx: 0,
                    gestion_rx: 0,
                    oidas: 0,
                    acuses: [0; 3],
                });
                self.peers.len() - 1
            }
        };
        let Some(p) = self.peers.get_mut(k) else { return Ok(()) };
        let antes = p.estado;
        p.estado = estado;
        p.mac = e.mac;
        if let Some(l) = e.enlaces.first() {
            p.tasas = u32::from(l.tasas) & 0x0fff;
            p.ht = false;
            if let Some(h) = l.ht {
                let cap = u16::from_le_bytes([h[0], h[1]]);
                p.ht = true;
                p.tasas |= u32::from(h[3]) << 12;
                if self.v.tx >= 2 {
                    p.tasas |= u32::from(h[4]) << 20;
                }
                p.gi_corto = cap & ((1 << 5) | (1 << 6)) != 0;
                p.ancho40 = l.ancho == Ancho::M40;
                p.factor = h[2] & 3;
                p.densidad = (h[2] >> 2) & 7;
            }
        }
        let (macid, factor, densidad, ht) = (p.macid, p.factor, p.densidad, p.ht);
        if estado >= EstadoEstacion::Asociada {
            self.mudos = 0;
            if ht {
                self.limites_de_agregacion(factor, densidad);
            }
            self.mascara_de_tasas(k, true);
            if punto && antes < EstadoEstacion::Asociada {
                self.informar_conexion(macid, r::H2C_MACID_ROLE_STA as u8, true);
            }
        }
        Ok(())
    }

    fn quitar_estacion(&mut self, id: u16) -> Result<(), Fallo> {
        let Some(k) = self.peers.iter().position(|p| p.id == id) else { return Ok(()) };
        let p = self.peers.remove(k);
        if self.encendida && self.es_punto() {
            self.informar_conexion(p.macid, r::H2C_MACID_ROLE_STA as u8, false);
        } else if self.encendida && p.estado < EstadoEstacion::Asociada && p.gestion_tx != 0 {
            let sin_terminar = if self.bus.en_vuelo() { ", con envíos sin terminar en el USB o el bus" } else { "" };
            let (_, fallos) = self.bus.errores();
            self.diario.avisar(format!(
                "no se completó la conexión: {} tramas de gestión mandadas al punto y {} recibidas de él{}; {} tramas oídas del punto; acuses: {} sí, {} no, {} reintentos; {} respuestas de cualquiera desde que se encendió; el chip {} encendido; {}; {} fallos del transporte al enviar; {}",
                p.gestion_tx,
                p.gestion_rx,
                sin_terminar,
                p.oidas,
                p.acuses[0],
                p.acuses[1],
                p.acuses[2],
                self.para_mi,
                if self.venia_encendido { "venía" } else { "no venía" },
                self.estado_de_la_radio(),
                fallos,
                mac::estado_del_envio(&self.bus)
            ));
            // Tres envíos son una autenticación entera. Si el punto se oye y no contestó
            // ninguno, se empieza de cero con el chip.
            if p.gestion_tx >= 3 && p.gestion_rx == 0 && p.oidas != 0 && self.mudos < REINTENTOS_MUDO {
                self.mudos += 1;
                self.revivir = true;
            }
        }
        self.puestas.retain(|c| c.estacion != Some(id));
        self.claves.quitar_todas(&self.bus, |_, e| e == Some(id));
        Ok(())
    }

    fn poner_clave(&mut self, c: &Clave) -> Result<UsoClave, Fallo> {
        self.exigir_encendida()?;
        if !matches!(c.cifrado, Cifrado::Wep40 | Cifrado::Wep104 | Cifrado::Tkip | Cifrado::Ccmp128) {
            return Err(Fallo::no_soportado("ese cifrado en el chip"));
        }
        let mac = match c.estacion {
            Some(id) => match self.peers.iter().find(|p| p.id == id) {
                Some(p) => p.mac,
                None => return Err(Fallo::protocolo("la clave es de una estación que no está puesta")),
            },
            None => [0xff; 6],
        };
        claves::activar_motor(&self.bus);
        let lugar = self.claves.poner(&self.bus, c, &mac)?;
        self.puestas.retain(|p| !(p.interfaz == c.interfaz && p.estacion == c.estacion && p.indice == c.indice));
        self.puestas.push(Puesta {
            interfaz: c.interfaz,
            estacion: c.estacion,
            indice: c.indice,
            cifrado: c.cifrado,
            lugar,
        });
        Ok(UsoClave { cabecera: CabeceraClave::Equipo, hueco_final: false, michael_equipo: true, gestion_equipo: true })
    }

    fn quitar_clave(&mut self, interfaz: u8, estacion: Option<u16>, _enlace: u8, indice: u8) -> Result<(), Fallo> {
        self.puestas.retain(|p| !(p.interfaz == interfaz && p.estacion == estacion && p.indice == indice));
        if self.encendida {
            self.claves.quitar(&self.bus, interfaz, estacion, indice);
        }
        Ok(())
    }

    fn agregacion(&mut self, estacion: u16, tid: u8, que: AccionBa) -> Result<u16, Fallo> {
        let Some(p) = self.peers.iter_mut().find(|p| p.id == estacion) else {
            return Err(Fallo::protocolo("esa estación no está puesta"));
        };
        let bit = 1u16 << (tid & 15);
        match que {
            // El MAC contesta los acuses en bloque solo.
            AccionBa::RecibirDesde { .. } | AccionBa::DejarDeRecibir | AccionBa::PrepararEnvio => {}
            AccionBa::Enviar { .. } => p.agregando |= bit,
            AccionBa::DejarDeEnviar => p.agregando &= !bit,
        }
        Ok(0)
    }

    fn medidas(&mut self, estacion: u16) -> Option<MedidasEstacion> {
        let p = self.peers.iter().find(|p| p.id == estacion)?;
        Some(MedidasEstacion {
            senal: (p.senal / 8) as i8,
            tasa_tx: p.tasa_tx,
            tasa_rx: p.tasa_rx,
            tx_reintentos: p.reintentos,
            tx_fallidas: p.fallidas,
            sin_actividad_ms: self.reloj.saturating_sub(p.visto).saturating_mul(1000).min(u64::from(u32::MAX)) as u32,
        })
    }

    fn vaciar(&mut self, _interfaz: u8, _tirar: bool) {
        if !self.encendida {
            return;
        }
        // Lo encolado se deja salir hasta 200 ms.
        for _ in 0..200 {
            if !self.bus.en_vuelo() {
                break;
            }
            pausa_us(1000);
        }
    }

    fn tsf(&mut self, _interfaz: u8) -> Option<u64> {
        if !self.encendida {
            return None;
        }
        for _ in 0..3 {
            let alto = self.bus.leer32(r::TSFTR + 4);
            let bajo = self.bus.leer32(r::TSFTR);
            if self.bus.leer32(r::TSFTR + 4) == alto {
                return Some((u64::from(alto) << 32) | u64::from(bajo));
            }
        }
        None
    }

    fn fijar_baliza(&mut self, interfaz: u8, _enlace: u8, baliza: Option<&Baliza>) -> Result<(), Fallo> {
        self.exigir_encendida()?;
        if !self.es_punto() || self.interfaz.as_ref().is_none_or(|i| i.id != interfaz) {
            return Err(Fallo::protocolo("esa interfaz no es un punto de acceso"));
        }
        match baliza {
            Some(b) => {
                if b.intervalo != 0 {
                    self.bus.escribir16(r::BCN_INTERVAL, b.intervalo);
                }
                self.baliza = Some(b.clone());
                self.descargar_baliza()?;
                self.balizar(true);
            }
            None => {
                self.balizar(false);
                self.baliza = None;
            }
        }
        Ok(())
    }

    fn fijar_tim(&mut self, _interfaz: u8, aid: u16, hay: bool) -> Result<(), Fallo> {
        let Some(byte) = self.tim.get_mut(usize::from(aid / 8)) else {
            return Err(Fallo::protocolo("ese identificador de asociación no cabe en el TIM"));
        };
        let antes = *byte;
        if hay {
            *byte |= 1 << (aid % 8);
        } else {
            *byte &= !(1 << (aid % 8));
        }
        if *byte != antes && self.encendida {
            self.descargar_baliza()?;
        }
        Ok(())
    }

    fn filtrar(&mut self, f: &Filtro) -> Result<(), Fallo> {
        self.exigir_encendida()?;
        self.filtro = *f;
        self.filtro_de_recepcion();
        Ok(())
    }

    fn contadores(&self) -> Contadores {
        let mut c = self.contadores.clone();
        let (rx, tx) = self.bus.errores();
        c.otros.push((String::from("errores del transporte al recibir"), rx));
        c.otros.push((String::from("errores del transporte al enviar"), tx));
        c
    }
}

impl<B: Bus + Send> Comun for Realtek<B> {
    fn describir(&self) -> String {
        format!(
            "{}\ndirección {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}\n{}T{}R, {}{}\nfirmware {}\nradio {}, canal {}\nestaciones {}, claves {}, reparto con Bluetooth {}",
            ControladorWifi::chip(self),
            self.direccion[0],
            self.direccion[1],
            self.direccion[2],
            self.direccion[3],
            self.direccion[4],
            self.direccion[5],
            self.v.tx,
            self.v.rx,
            if self.v.umc { "fábrica UMC" } else { "fábrica TSMC" },
            if self.v.bluetooth { ", con Bluetooth" } else { "" },
            self.nombre_firmware,
            if self.encendida { "encendida" } else { "apagada" },
            self.canal.as_ref().and_then(|(_, c)| canal_de(c.primario)).unwrap_or(0),
            self.peers.len(),
            self.puestas.len(),
            self.bluetooth.reparto
        )
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.bus.ausente()
    }

    fn suspender(&mut self) -> Vec<String> {
        let estaba = self.encendida;
        self.detener();
        if estaba { alloc::vec![String::from("radio apagada y chip sin alimentación")] } else { Vec::new() }
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        // Sin alimentación no conserva nada: el servicio lo vuelve a poner.
        self.encendida = false;
        self.olvidar();
        let _ = self.bus.tomar_error();
        let cfg = self.bus.leer32(r::SYS_CFG);
        if self.bus.ausente() || cfg == 0xffff_ffff {
            return Err(Fallo::nuevo(Causa::Ausente, String::from("el chip no está tras reanudar")));
        }
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: Vec::new() })
    }
}
